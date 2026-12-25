//! Sending IndexNow submissions: the settings, the event other modules
//! announce, the job that posts, and the route that publishes the key.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use laterite_admin::axum::http::StatusCode;
use laterite_admin::axum::response::IntoResponse;
use laterite_admin::axum::routing::get;
use laterite_admin::axum::Router;
use laterite_admin::routes::{PublicRoute, RouteCtx};
use laterite_admin::settings::SettingsModel;
use laterite_core::queue::{Job, JobCx, JobError};
use laterite_core::strata::async_trait;
use laterite_core::{
    Db, Event, EventCx, EventError, Listener, ModelListener, Op, Queue, Record, SavedCx,
};
use serde::{Deserialize, Serialize};

use super::settings::SitemapSettings;
use super::{UrlSource, UrlSourceReg};
use crate::indexnow::{absolute, changed, submissions, valid_key, ENDPOINT};

/// The site's address, known once its routes have mounted. A process that
/// mounts none (a worker, a command) announces absolute addresses.
static BASE: OnceLock<String> = OnceLock::new();

/// Every module's sitemap source, collected with the routes.
static SOURCES: OnceLock<Vec<Arc<dyn UrlSource>>> = OnceLock::new();

/// The queue and every [`PageSourceReg`], collected with the routes, for the
/// listener that hears record writes.
static QUEUE: OnceLock<Queue> = OnceLock::new();
static PAGES: OnceLock<Vec<(String, PagesOf)>> = OnceLock::new();

/// Where the sitemap as last seen is kept: each address and when it changed.
const SEEN: &str = "rainmill.discovery::indexnow.seen";

/// **Settings → Discovery → Change Notices**.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexNowSettings {
    /// Whether changed addresses are sent at all.
    #[serde(default)]
    pub enabled: bool,
    /// The site's key. Blank until the first use writes one.
    #[serde(default)]
    pub key: String,
    /// Where submissions go. Blank is [`ENDPOINT`].
    #[serde(default)]
    pub endpoint: String,
}

impl SettingsModel for IndexNowSettings {
    const CODE: &'static str = "rainmill.discovery.indexnow";
}

impl IndexNowSettings {
    fn endpoint(&self) -> &str {
        match self.endpoint.trim() {
            "" => ENDPOINT,
            set => set,
        }
    }
}

async fn settings(db: &Db) -> IndexNowSettings {
    laterite_admin::settings::load::<IndexNowSettings>(db)
        .await
        .unwrap_or_default()
}

/// The settings with a key in them: one is made and saved the first time.
async fn keyed(db: &Db) -> Result<IndexNowSettings, String> {
    let mut current = settings(db).await;
    let key = current.key.trim().to_string();
    if valid_key(&key) {
        current.key = key;
        return Ok(current);
    }
    if !key.is_empty() {
        return Err("the key must be 8 to 128 letters, digits or hyphens".to_string());
    }
    current.key = {
        use rand::RngCore;
        let mut bytes = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut bytes);
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    };
    laterite_admin::settings::save(db, &current)
        .await
        .map_err(|e| e.to_string())?;
    Ok(current)
}

type PagesOf = Arc<dyn Fn(&Record) -> Vec<String> + Send + Sync>;

/// A kind of record that has pages on the site.
///
/// A module registers one for an entity it owns, with a function from a
/// record to the paths of the pages it changes. Each time such a record is
/// saved or deleted through the record layer, those pages are announced.
///
/// The function gets the record as the write held it, which for a form is
/// the fields the form carries. It answers with no paths for a record that
/// has no page, such as a draft.
pub struct PageSourceReg {
    /// The entity whose records have pages.
    pub entity: String,
    /// The pages a record changes: paths on this site or absolute addresses.
    pub pages: PagesOf,
}

impl PageSourceReg {
    /// Records of `entity` change the pages `pages` answers with.
    pub fn for_entity(
        entity: impl Into<String>,
        pages: impl Fn(&Record) -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            entity: entity.into(),
            pages: Arc::new(pages),
        }
    }
}

/// Hears every record write and announces the pages of the kinds declared.
pub(super) struct Records;

impl Records {
    async fn announce(db: &Db, rec: &Record) {
        let (Some(sources), Some(queue)) = (PAGES.get(), QUEUE.get()) else {
            return;
        };
        let paths: Vec<String> = sources
            .iter()
            .filter(|(entity, _)| entity == rec.entity())
            .flat_map(|(_, pages)| pages(rec))
            .collect();
        if paths.is_empty() || !settings(db).await.enabled {
            return;
        }
        let base = BASE.get().map(String::as_str);
        let urls: Vec<String> = paths.iter().filter_map(|p| absolute(base, p)).collect();
        if urls.is_empty() {
            return;
        }
        // The write is already committed and must not hear of a failure here:
        // the hourly look at the sitemap announces what this could not.
        if let Err(e) = queue.push(&Submit { urls }).await {
            tracing::warn!(error = %e, entity = rec.entity(), "a change notice could not be queued");
        }
    }
}

#[async_trait]
impl ModelListener for Records {
    async fn after_save(&self, cx: &SavedCx<'_>, rec: &Record, _op: Op) {
        Self::announce(cx.db(), rec).await;
    }

    async fn after_delete(&self, cx: &SavedCx<'_>, rec: &Record) {
        Self::announce(cx.db(), rec).await;
    }
}

/// Pages were added, changed or removed.
///
/// A module announces this after its write has committed, with the paths or
/// absolute addresses of the pages. When change notices are switched on,
/// search engines are told.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PagesChanged {
    /// The pages: paths on this site (`/news/first`) or absolute addresses.
    pub urls: Vec<String>,
}

impl PagesChanged {
    /// The pages at `urls` changed.
    pub fn new(urls: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            urls: urls.into_iter().map(Into::into).collect(),
        }
    }
}

impl Event for PagesChanged {
    const NAME: &'static str = "rainmill.discovery.pages_changed";
}

/// Hears [`PagesChanged`] and leaves the sending to a job.
pub(super) struct Hear;

#[async_trait]
impl Listener<PagesChanged> for Hear {
    async fn handle(&self, cx: &EventCx<'_>, event: &PagesChanged) -> Result<(), EventError> {
        if !settings(cx.db()).await.enabled {
            return Ok(());
        }
        let base = BASE.get().map(String::as_str);
        let urls: Vec<String> = event
            .urls
            .iter()
            .filter_map(|url| absolute(base, url))
            .collect();
        if urls.is_empty() {
            return Ok(());
        }
        let job = Submit { urls };
        match cx.queue() {
            Some(queue) => {
                queue.push(&job).await?;
            }
            // Nothing can retry it later, so this try is the only one. The
            // announcer never hears of a failure either way.
            None => send(cx.db(), &job.urls).await.map_err(|sent| match sent {
                Sent::Later(_, why) | Sent::Again(why) | Sent::Never(why) => {
                    EventError::from(laterite_core::CoreError::Config(why))
                }
            })?,
        }
        Ok(())
    }
}

/// Posts changed addresses to the service.
#[derive(Debug, Serialize, Deserialize)]
pub struct Submit {
    /// The addresses, absolute.
    pub urls: Vec<String>,
}

#[async_trait]
impl Job for Submit {
    const NAME: &'static str = "rainmill.discovery::submit";

    fn tries(&self) -> u32 {
        5
    }

    fn backoff(&self, attempt: u32) -> Duration {
        Duration::from_secs(60 * 2u64.pow(attempt.min(6)))
    }

    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_secs(45))
    }

    async fn run(&self, cx: &JobCx) -> Result<(), JobError> {
        match send(cx.db(), &self.urls).await {
            Ok(()) => Ok(()),
            Err(Sent::Later(wait, why)) => Err(JobError::release(wait, why)),
            Err(Sent::Again(why)) => Err(JobError::retry(why)),
            Err(Sent::Never(why)) => Err(JobError::fail(why)),
        }
    }
}

/// Why a submission did not go.
enum Sent {
    /// The service asked for a wait.
    Later(Duration, String),
    /// It may go on another try: the service or the network failed.
    Again(String),
    /// It will not go as it stands: the key or the addresses were refused.
    Never(String),
}

async fn send(db: &Db, urls: &[String]) -> Result<(), Sent> {
    let current = settings(db).await;
    if !current.enabled {
        return Ok(());
    }
    let current = keyed(db).await.map_err(Sent::Never)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| Sent::Again(e.to_string()))?;
    for body in submissions(&current.key, urls) {
        let response = client
            .post(current.endpoint())
            .json(&body)
            .send()
            .await
            .map_err(|e| Sent::Again(format!("could not reach the service: {e}")))?;
        let status = response.status().as_u16();
        match status {
            200 | 202 => {}
            429 => {
                let wait = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(600);
                return Err(Sent::Later(
                    Duration::from_secs(wait),
                    "the service asked for fewer requests".to_string(),
                ));
            }
            403 => {
                return Err(Sent::Never(format!(
                    "the key was refused (403): the service could not read it at {}",
                    body.key_location
                )))
            }
            400 | 422 => {
                return Err(Sent::Never(format!(
                    "the addresses were refused ({status}): they must belong to {}",
                    body.host
                )))
            }
            _ => return Err(Sent::Again(format!("the service answered {status}"))),
        }
    }
    Ok(())
}

/// Publishes the key, which is how the service knows a submission is the
/// site's own. Nothing is published while change notices are off.
pub(super) struct KeyFile;

impl PublicRoute for KeyFile {
    fn mount(&self, ctx: &RouteCtx) -> Router {
        let _ = BASE.set(ctx.base_url().trim_end_matches('/').to_string());
        let _ = QUEUE.set(ctx.queue().clone());
        let _ = PAGES.set(
            ctx.contributions::<PageSourceReg>()
                .into_iter()
                .map(|reg| (reg.entity.clone(), reg.pages.clone()))
                .collect(),
        );
        let _ = SOURCES.set(
            ctx.contributions::<UrlSourceReg>()
                .into_iter()
                .map(|reg| reg.source.clone())
                .collect(),
        );
        let db = ctx.db().clone();
        Router::new().route(
            "/",
            get(move || {
                let db = db.clone();
                async move {
                    if !settings(&db).await.enabled {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    match keyed(&db).await {
                        Ok(current) => {
                            ([("content-type", "text/plain; charset=utf-8")], current.key)
                                .into_response()
                        }
                        Err(_) => StatusCode::NOT_FOUND.into_response(),
                    }
                }
            }),
        )
    }
}

/// The route the key is published at.
pub(super) fn key_route() -> laterite_admin::routes::PublicRouteReg {
    laterite_admin::routes::PublicRouteReg::new(crate::indexnow::KEY_PATH, Arc::new(KeyFile))
}

/// Looks at the sitemap and announces what moved since the last look: a new
/// page, one whose last change is newer, one that is gone. This catches what
/// no event told of: a page changed by an import, a command or the calendar.
pub(super) async fn sweep(
    cx: laterite_core::schedule::ScheduleCx,
) -> laterite_core::CoreResult<()> {
    let db = cx.db();
    if !settings(db).await.enabled {
        return Ok(());
    }
    // A process that mounted no routes knows neither the site nor its sources.
    let (Some(base), Some(sources)) = (BASE.get(), SOURCES.get()) else {
        return Ok(());
    };
    let mut entries = laterite_admin::settings::load::<SitemapSettings>(db)
        .await
        .unwrap_or_default()
        .into_document()
        .entries;
    for source in sources {
        entries.extend(source.urls(db).await);
    }
    let now: std::collections::BTreeMap<String, String> = entries
        .into_iter()
        .filter_map(|entry| {
            let at = entry.lastmod.map(|at| at.to_rfc3339()).unwrap_or_default();
            Some((absolute(Some(base), &entry.loc)?, at))
        })
        .collect();
    let before = cx
        .parameters()
        .get::<std::collections::BTreeMap<String, String>>(SEEN)
        .await?
        .unwrap_or_default();
    let urls = changed(&before, &now);
    if urls.is_empty() {
        return Ok(());
    }
    cx.queue().push(&Submit { urls }).await?;
    cx.parameters().set(SEEN, &now).await
}
