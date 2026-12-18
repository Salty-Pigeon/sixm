//! The addons marketplace's site: one page, its style and its script
//! (`assets/addons/`), and the help pages' words (`content/addons/`).
//! `crate::addons` serves them. The script draws everything from
//! `/v1/market/...`, and puts what people wrote on the page as text, never
//! as HTML.

use crate::page::{COMMON, escape, navigation};

const STYLE: &str = include_str!("../assets/addons/site.css");
pub const JS: &str = include_str!("../assets/addons/site.js");

/// The help and policy pages, by the name in their address.
const DOCS: &[(&str, &str)] = &[
    ("faq", include_str!("../content/addons/faq.json")),
    ("buying", include_str!("../content/addons/buying.json")),
    ("refunds", include_str!("../content/addons/refunds.json")),
    ("selling", include_str!("../content/addons/selling.json")),
    ("content-rules", include_str!("../content/addons/content-rules.json")),
    ("about", include_str!("../content/addons/about.json")),
    ("contact", include_str!("../content/addons/contact.json")),
    ("terms", include_str!("../content/addons/terms.json")),
    ("privacy", include_str!("../content/addons/privacy.json")),
    ("seller-agreement", include_str!("../content/addons/seller-agreement.json")),
];

/// One help page's JSON, as the script reads it.
pub fn doc(slug: &str) -> Option<&'static str> {
    DOCS.iter().find(|d| d.0 == slug).map(|d| d.1)
}

const SVG: &str = "viewBox=\"0 0 24 24\" width=\"20\" height=\"20\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"";

/// The page: a frame the script fills. `hub_url`: the hub's own site, if known.
pub fn html(name: &str, hub_url: &str) -> String {
    let nav = navigation(name, hub_url, Some("#/"), true, "");
    let name = escape(name);
    let home = if hub_url.is_empty() { String::new() } else { format!(" <a href=\"{}\">{name} home</a>", escape(hub_url)) };
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta name=\"description\" content=\"Gamemodes, maps, vehicles and scripts for {name} servers, made by the community. Free and paid.\">\
<meta name=\"theme-color\" content=\"#0e1014\"><title>{name} Addons</title><style>{COMMON}{STYLE}</style></head><body>\
<a class=\"btn sm skip\" id=\"skip\" href=\"#/\">Skip to the page</a>\
{nav}<header><div class=\"bar\"><a class=\"brand\" href=\"#/\"><span class=\"mark\"><svg {SVG}><path d=\"M12 3l8 4.5v9L12 21l-8-4.5v-9zM4 7.5l8 4.5 8-4.5M12 12v9\"/></svg></span><span>Marketplace</span></a>\
<form class=\"find\" id=\"find\" role=\"search\"><svg {SVG}><path d=\"M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14zM20 20l-4-4\"/></svg>\
<input id=\"q\" type=\"search\" placeholder=\"Search addons\" aria-label=\"Search addons\" autocomplete=\"off\"></form>\
<nav id=\"nav\" aria-label=\"Main\"></nav><div id=\"side\"></div></div></header>\
<main id=\"main\" tabindex=\"-1\"><noscript><p>Turn on JavaScript to use {name} Addons.</p></noscript></main>\
<footer><div class=\"foot\"><div id=\"foot\"></div><div class=\"fine\">\
<p>Prices are in US dollars. Other currencies shown are rough conversions.{home}</p>\
<p>{name} is not affiliated with or endorsed by Rockstar Games or Take-Two Interactive.</p></div></div></footer>\
<script src=\"/addons.js\"></script></body></html>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_escapes_its_name_and_loads_only_its_script() {
        let page = html("Roo <b>", "https://hub.example/?a=\"b\"");
        assert!(page.contains("Roo &lt;b&gt; Addons</title>") && !page.contains("Roo <b>"));
        assert!(page.contains("href=\"https://hub.example/?a=&quot;b&quot;\""));
        assert_eq!(page.matches("<script").count(), 1);
        assert!(page.contains("<script src=\"/addons.js\"></script>"));
        // Nothing people wrote is ever put on the page as HTML.
        assert!(!JS.contains("innerHTML") && !JS.contains("document.write") && !JS.contains("eval(") && !JS.contains("insertAdjacentHTML"));
        // The style can't fetch anything but the site's own fonts.
        let style = format!("{COMMON}{STYLE}");
        assert_eq!(style.matches("url(").count(), 2);
        assert!(!style.contains("</style") && !style.contains("@import"));
    }

    /// Every help page is JSON of the shape the script draws, and its links
    /// and `{tokens}` are ones the script knows.
    #[test]
    fn the_help_pages_are_well_formed() {
        const TOKENS: &[&str] = &["name", "fee", "keep", "release_days", "answer_days", "offer_days", "max_file", "min_price", "max_addon_price", "max_job_price"];
        const ROUTES: &[&str] = &["", "signin", "sell", "requests", "new-request", "account", "help", "edit"];
        fn text(s: &str, slug: &str) {
            assert!(!s.contains('<') && !s.contains("http"), "{slug}: markup or an outside link in {s:?}");
            let mut rest = s;
            while let Some(at) = rest.find('{') {
                let end = rest[at..].find('}').unwrap_or_else(|| panic!("{slug}: open brace in {s:?}"));
                assert!(TOKENS.contains(&&rest[at + 1..at + end]), "{slug}: unknown token in {s:?}");
                rest = &rest[at + end..];
            }
            let mut rest = s;
            while let Some(at) = rest.find("](") {
                let link = &rest[at + 2..at + rest[at..].find(')').unwrap_or_else(|| panic!("{slug}: open link in {s:?}"))];
                let mut parts = link.strip_prefix("#/").unwrap_or_else(|| panic!("{slug}: link {link:?} leaves the site")).split('/');
                let page = parts.next().unwrap_or_default();
                assert!(ROUTES.contains(&page), "{slug}: link to unknown page {link:?}");
                if page == "help" {
                    if let Some(to) = parts.next() {
                        assert!(to != "faq" && doc(to).is_some(), "{slug}: link to unknown help page {link:?}");
                    }
                }
                rest = &rest[at + 2..];
            }
        }
        for (slug, json) in DOCS {
            let d: serde_json::Value = serde_json::from_str(json).unwrap_or_else(|e| panic!("{slug}: {e}"));
            text(d["title"].as_str().unwrap_or_else(|| panic!("{slug}: no title")), slug);
            if let Some(topics) = d["topics"].as_array() {
                assert!(!topics.is_empty());
                for t in topics {
                    text(t["name"].as_str().unwrap(), slug);
                    for i in t["items"].as_array().unwrap() {
                        text(i["q"].as_str().unwrap(), slug);
                        text(i["a"].as_str().unwrap(), slug);
                    }
                }
                continue;
            }
            text(d["intro"].as_str().unwrap_or_default(), slug);
            let sections = d["sections"].as_array().unwrap_or_else(|| panic!("{slug}: no sections"));
            assert!(!sections.is_empty());
            for s in sections {
                text(s["h"].as_str().unwrap(), slug);
                for b in s["blocks"].as_array().unwrap() {
                    let b = b.as_object().unwrap();
                    assert_eq!(b.len(), 1, "{slug}: a block is one thing");
                    let (k, v) = b.iter().next().unwrap();
                    match k.as_str() {
                        "p" | "note" => text(v.as_str().unwrap(), slug),
                        "ul" | "ol" => v.as_array().unwrap().iter().for_each(|x| text(x.as_str().unwrap(), slug)),
                        "contact" => assert_eq!(v.as_bool(), Some(true)),
                        other => panic!("{slug}: unknown block {other}"),
                    }
                }
            }
        }
    }
}
