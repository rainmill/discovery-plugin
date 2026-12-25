# Rainmill Discovery

The files a site publishes about itself, for [Laterite](https://laterite.rs):
`robots.txt`, `sitemap.xml`, `llms.txt`, `humans.txt` and `security.txt`.

These are small documents at conventional paths that something arriving at the
site reads to find out about it. They are policy rather than derivation: what a
site allows a crawler to do, and which of its URLs it advertises, are the site's
decisions, not its framework's. That is why they live in a plugin.

## Two surfaces, one definition

Each document renders purely and synchronously, which is what lets one definition
serve both kinds of site:

- **A database-backed site** edits the documents in the admin, and a route
  renders each one per request.
- **A static website** keeps them as YAML under `plugins/rainmill.discovery/`,
  and the build writes them.

The plugin declares `static = true`, so a static website made with
`lat new --static` installs it:

```bash
lat plugin add https://github.com/rainmill/discovery-plugin
```

```yaml
# plugins/rainmill.discovery/robots.yaml
groups:
  - agents: ["*"]
    disallow: ["/drafts/"]
    crawl_delay: 10
sitemaps: []
```

```yaml
# plugins/rainmill.discovery/sitemap.yaml
entries:
  - loc: /
    priority: 1.0
    changefreq: weekly
```

`robots.yaml` and `sitemap.yaml` are optional: without them the policy allows
everything and the sitemap lists every page the build wrote (it always does,
beside the entries given and the URLs other modules contribute).
`llms.yaml`, `humans.yaml` and `security.yaml` hold those documents as the
crate's types deserialise, and are written when present.

The documents render from the framework's site envelope
(`laterite_core::site::{SiteContext, SiteFile}`), re-exported here, so a Rust
generator can also render them itself:

```rust
use rainmill_discovery::{SiteContext, SiteFile, robots::{Group, Robots}};

let cx = SiteContext::new("https://acme.example");
let robots = Robots { groups: vec![Group::all().disallow("/private/")], sitemaps: vec!["/sitemap.xml".into()] };
site.file(robots.path(), &robots.render(&cx))?;
```

An application with an admin takes the default features and gets the settings
screens and routes.

## The admin exclusion

A site with a panel must keep crawlers out of it, using the path the panel
actually mounted at rather than a hardcoded `/admin`. That lives inside the pure
render, so no surface can forget it.

It is repeated in **every** user-agent group, not only `*`. Under RFC 9309 a
crawler obeys only the most specific group matching it, so an exclusion in `*`
does not reach a crawler that names itself.

## Contributing URLs to the sitemap

The sitemap knows nothing about content types. A module that owns pages answers
for them:

```rust
use rainmill_discovery::admin::{UrlSource, UrlSourceReg};
use rainmill_discovery::sitemap::Entry;

#[async_trait]
impl UrlSource for Pages {
    async fn urls(&self, db: &Db) -> Vec<Entry> {
        load_published(db).await.into_iter()
            .map(|page| Entry::new(page.path).lastmod(page.updated_at))
            .collect()
    }
}

// from the module's `register`
registry.add(UrlSourceReg::new("acme.pages", Arc::new(Pages)));
```

Sources are collected once at boot, so registration order does not matter, and
the sitemap never goes looking for content: content declares itself.

## Contributing sections to llms.txt

The site's name, summary and guidance are written under **Settings → Discovery
→ Summary for Language Models**. A module adds the sections that follow its
records:

```rust
use rainmill_discovery::admin::{LlmsSource, LlmsSourceReg};
use rainmill_discovery::llms::{Link, LinkSection};

#[async_trait]
impl LlmsSource for News {
    async fn sections(&self, db: &Db) -> Vec<LinkSection> {
        let count = published(db).await;
        vec![LinkSection::new("News")
            .summary("What the company announced.")
            .link(Link::new("Latest", "/news").note(format!("{count} articles")))]
    }
}

// from the module's `register`
registry.add(LlmsSourceReg::new("acme.news", Arc::new(News)));
```

Rule | Result
--- | ---
Order | Contributed sections first, in the order their modules registered, then the site's own, then `Optional`.
Same title | The sections join: the first summary is kept and the links follow one another.
Title `Optional` | The links join those a reader may skip.
No sections returned | The module adds nothing.

Sources are read on each request. A static build reads them once, when
`llms.yaml` exists.

## A file for one part of the site

A module serves an `llms.txt` of its own for the pages under a path, and the
site's file links to it under **More detail**:

```rust
use rainmill_discovery::admin::{llms_file, LlmsFile};
use rainmill_discovery::llms::{Link, LinkSection, Llms};

#[async_trait]
impl LlmsFile for NewsFile {
    async fn file(&self, db: &Db) -> Llms {
        let mut articles = LinkSection::new("Articles");
        for article in published(db).await {
            articles = articles.link(Link::new(article.title, article.path).note(article.date));
        }
        Llms { title: "Acme news".into(), sections: vec![articles], ..Default::default() }
    }
}

// from the module's `register`
llms_file(registry, "/news", "News, article by article", Some("Every article with its date"), Arc::new(NewsFile));
```

Argument | Meaning
--- | ---
`path` | The path the file covers. It is served at `{path}/llms.txt`.
`title` | The link's text in the site's file.
`note` | What follows the link there.
`file` | What answers with the file, read on each request.

## Change notices (IndexNow)

**Settings → Discovery → Change Notices** sends the address of a new, changed
or removed page to [IndexNow](https://www.indexnow.org), which passes it to
Bing, Yandex, Seznam and Naver. Google does not take part.

Setting | Meaning
--- | ---
Send change notices | Off by default. While off, nothing is sent and the key is not published.
Key | Blank makes one on first use. Published at `/indexnow-key.txt`.
Service address | Blank is `https://api.indexnow.org/indexnow`.

A module declares which of its records have pages, and each save or delete
of one through the record layer is announced:

```rust
use rainmill_discovery::admin::PageSourceReg;

registry.add(PageSourceReg::for_entity("article", |article| {
    match (article.text("status"), article.text("slug")) {
        (Some("published"), Some(slug)) => vec![format!("/news/{slug}"), "/news".into()],
        _ => Vec::new(),
    }
}));
```

The function gets the record as the write held it and answers with every page
the record changes, or none for a record without a page.

A write that does not go through the record layer (a command, a job, a
transaction of the module's own) announces its pages with the event, once
it has committed:

```rust
use rainmill_discovery::admin::PagesChanged;

events.emit(&PagesChanged::new(["/news/first", "/news"])).await;
```

A path is put on the site's address; an absolute address is sent as given.

Once an hour the plugin compares the sitemap with the one it saw last and
announces what no event told of: a new address, one whose `lastmod` is newer,
one that is gone. The first look announces the whole sitemap.

Answer from the service | What happens
--- | ---
`200`, `202` | Done.
`429` | Sent again after the wait the service names.
`5xx`, or no answer | Retried five times, then listed under **Settings → System → Jobs**.
`400`, `403`, `422` | Listed under Jobs at once: the key or the addresses were refused.

A save never waits for a notice or fails with one. The sitemap carries every
address whether or not a notice went.

## Editing

With the `admin` feature, each document gets a settings screen under Discovery,
gated by `rainmill.discovery.manage`. The screens edit a flat projection of each
document (rows of text rather than nested structures); the projection is the only
place the editable shape and the rendered shape meet.
