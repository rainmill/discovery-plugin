# Changelog

Notable changes to `rainmill-discovery`. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/) as Cargo reads it: before 1.0 a minor
bump is breaking and a patch is additive.

## [Unreleased]

### Added

- `llms_file`: a module serves an `llms.txt` for the pages under one path, linked from the site's file.
- `LlmsSource`: a module contributes sections of `llms.txt` from its records, read on each request. A section takes an optional summary paragraph.
- Change notices: pages are sent to IndexNow as they change, switched on under Settings, Discovery. A module declares its records' pages with `PageSourceReg` or announces them with `PagesChanged`; an hourly look at the sitemap catches the rest.

### Breaking

- `llms::LinkSection` has a `summary` field: build one with `LinkSection::new`.
- Requires Laterite 0.13: the plugin declares itself in `plugin.yaml`, lists its versions in `updates/version.yaml`, and keeps its descriptors in `descriptors/`.

### Changed

- Requires Laterite 0.10.
- Settings labels are in title case (Crawler Rules, Security Contact).

## [0.1.0] - 2026-11-10

### Added

- First release. robots.txt, sitemap.xml, llms.txt, humans.txt and security.txt for Laterite. One definition serves a database-backed site and a static build.
