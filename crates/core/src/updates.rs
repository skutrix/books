//! Which published release of Skutrix Books to offer, if any.

use semver::Version;
use serde::{Deserialize, Serialize};

/// The file in a release that tells the desktop app where its installers are and how they are signed.
const MANIFEST: &str = "latest.json";

/// A release as GitHub lists it.
#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    pub body: Option<String>,
    pub html_url: String,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
}

/// A newer version to tell the owner about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Offer {
    pub version: String,
    /// What changed, as its maintainer wrote it. Markdown.
    pub notes: String,
    /// Where to read about it and download it by hand.
    pub page: String,
    /// What the desktop app installs it from. Absent, it can only be downloaded by hand.
    #[serde(skip)]
    pub manifest: Option<String>,
}

pub fn is_beta(version: &str) -> bool {
    Version::parse(version).is_ok_and(|v| !v.pre.is_empty())
}

/// The newest release above `current`. Betas only when asked for, whether the tag or the release says it is one.
pub fn offer(current: &str, releases: &[Release], betas: bool) -> Option<Offer> {
    let current = Version::parse(current).ok()?;
    let (version, release) = releases
        .iter()
        .filter(|r| !r.draft)
        .filter_map(|r| Some((Version::parse(r.tag_name.strip_prefix('v')?).ok()?, r)))
        .filter(|(v, r)| *v > current && (betas || (v.pre.is_empty() && !r.prerelease)))
        .max_by(|(a, _), (b, _)| a.cmp(b))?;
    Some(Offer {
        version: version.to_string(),
        notes: what_changed(release.body.as_deref().unwrap_or_default()),
        page: release.html_url.clone(),
        manifest: release.assets.iter().find(|a| a.name == MANIFEST).map(|a| a.browser_download_url.clone()),
    })
}

/// The part of the release's text under "What changed". The rest is about which file to download.
fn what_changed(body: &str) -> String {
    let body = body.replace("\r\n", "\n");
    let Some((_, after)) = body.split_once("## What changed\n") else { return String::new() };
    let mut rest = after.split("\n## ").next().unwrap_or_default();
    let mut text = String::new();
    while let Some((before, comment)) = rest.split_once("<!--") {
        text.push_str(before);
        rest = comment.split_once("-->").map_or("", |(_, after)| after);
    }
    text.push_str(rest);
    text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> Release {
        Release { tag_name: tag.into(), draft: false, prerelease: tag.contains('-'), body: None, html_url: format!("https://example.com/{tag}"), assets: vec![] }
    }

    fn offered(current: &str, tags: &[&str], betas: bool) -> Option<String> {
        offer(current, &tags.iter().map(|t| release(t)).collect::<Vec<_>>(), betas).map(|o| o.version)
    }

    #[test]
    fn the_newest_version_is_offered_whatever_order_they_are_listed_in() {
        assert_eq!(offered("0.1.0", &["v0.2.0", "v0.10.0", "v0.9.1"], false).as_deref(), Some("0.10.0"));
        assert_eq!(offered("0.1.0-beta.9", &["v0.1.0-beta.10", "v0.1.0-beta.2"], true).as_deref(), Some("0.1.0-beta.10"));
        assert_eq!(offered("0.1.0-beta.9", &["v0.1.0-beta.10", "v0.1.0"], true).as_deref(), Some("0.1.0"));
    }

    #[test]
    fn the_same_or_an_older_version_is_never_offered() {
        assert_eq!(offered("0.2.0", &["v0.2.0", "v0.1.9", "v0.2.0-beta.4"], true), None);
        assert_eq!(offered("0.2.0", &[], true), None);
    }

    #[test]
    fn a_beta_is_offered_only_to_those_who_want_betas() {
        assert_eq!(offered("0.1.0", &["v0.2.0-beta.1"], false), None);
        assert_eq!(offered("0.1.0", &["v0.2.0-beta.1"], true).as_deref(), Some("0.2.0-beta.1"));
        let marked = Release { prerelease: true, ..release("v0.2.0") };
        assert_eq!(offer("0.1.0", &[marked], false), None);
        assert!(is_beta("0.1.0-beta.4") && !is_beta("0.1.0"));
    }

    #[test]
    fn drafts_and_tags_that_are_not_versions_are_passed_over() {
        let draft = Release { draft: true, ..release("v0.3.0") };
        assert_eq!(offer("0.1.0", &[draft, release("nightly"), release("0.4.0"), release("vNext")], true), None);
    }

    #[test]
    fn only_what_changed_is_taken_from_the_text() {
        let body = "## What changed\r\n\r\n<!-- Replace this. -->\r\nReads statements of **any** bank.\r\n\r\n## Which file do I download?\r\n\r\nThis one.";
        let mut r = release("v0.2.0");
        r.body = Some(body.into());
        r.assets = vec![Asset { name: "latest.json".into(), browser_download_url: "https://example.com/latest.json".into() }];
        let offer = offer("0.1.0", &[r], false).unwrap();
        assert_eq!(offer.notes, "Reads statements of **any** bank.");
        assert_eq!(offer.manifest.as_deref(), Some("https://example.com/latest.json"));
        assert_eq!(what_changed("Hello"), "");
        assert_eq!(what_changed("## What changed\nA <!-- never closed"), "A");
    }
}
