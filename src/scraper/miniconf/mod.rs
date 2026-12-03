//! 会議の公式サイト (neurips.cc・iclr.cc・icml.cc) が公開する一覧 JSON から論文を取る．
//!
//! これらのサイトは MiniConf を使い，`/static/virtual/data/{会議}-{年}-orals-posters.json` に
//! 採択論文 (ポスターと口頭発表) の一覧を置いている．NeurIPS の予稿集サイトに本会議の回が
//! まだ載っていない年や，OpenReview がボット確認で匿名の取得を断る年の代わりに使う．
//! 要約が入っていない回 (ICLR 2026 など) は空のまま返し，`enrich` で補う．

use anyhow::{Context, Result, bail};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::time::Duration;

use crate::scraper::fetch_with_sleep;
use crate::types::{Paper, compute_id};

/// 一覧 JSON の URL．`host` は `https://neurips.cc` のような会議サイト，`short` は `neurips` のような接頭辞．
pub fn data_url(host: &str, short: &str, year: u16) -> String {
    format!("{host}/static/virtual/data/{short}-{year}-orals-posters.json")
}

fn compute_hash(title: &str, abstract_text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{}{}", title, abstract_text).as_bytes());
    format!("{:x}", hasher.finalize())
}

/// 一覧 JSON の 1 件．`site_url` は会議サイトの論文の頁 (要約が一覧に無いときにここから取る)
#[derive(Debug, Clone)]
pub struct MiniconfPaper {
    pub paper: Paper,
    pub site_url: String,
}

/// 一覧 JSON を取得して論文にする．
pub async fn fetch_papers(
    client: &reqwest::Client,
    host: &str,
    short: &str,
    year: u16,
    conf_id: &str,
    interval: Duration,
) -> Result<Vec<Paper>> {
    Ok(fetch_entries(client, host, short, year, conf_id, interval)
        .await?
        .into_iter()
        .map(|e| e.paper)
        .collect())
}

/// 一覧 JSON を取得して，論文と会議サイトの頁の組にする．
pub async fn fetch_entries(
    client: &reqwest::Client,
    host: &str,
    short: &str,
    year: u16,
    conf_id: &str,
    interval: Duration,
) -> Result<Vec<MiniconfPaper>> {
    let url = data_url(host, short, year);
    let body = fetch_with_sleep(client, &url, interval)
        .await
        .with_context(|| format!("failed to fetch MiniConf data: {url}"))?;
    let entries = parse_entries(&body, host, conf_id, year)?;
    if entries.is_empty() {
        bail!("MiniConf data has no papers: {url}");
    }
    let without_abstract = entries
        .iter()
        .filter(|e| e.paper.r#abstract.is_empty())
        .count();
    tracing::info!(
        "{conf_id} {year}: {} papers from {url} ({without_abstract} without abstract)",
        entries.len()
    );
    Ok(entries)
}

/// 会議サイトの論文の頁から要約を取る．
pub async fn fetch_site_abstract(
    client: &reqwest::Client,
    site_url: &str,
    interval: Duration,
) -> Result<String> {
    let html = fetch_with_sleep(client, site_url, interval).await?;
    parse_site_abstract(&html).with_context(|| format!("no abstract on {site_url}"))
}

/// 論文の頁の要約 (MiniConf の `abstract-text-inner`．古い頁は `#abstract`)
pub fn parse_site_abstract(html: &str) -> Option<String> {
    let doc = scraper::Html::parse_document(html);
    for sel in [
        ".abstract-text-inner",
        "#abstractText",
        "#abstract",
        "div.abstract",
    ] {
        let selector = scraper::Selector::parse(sel).ok()?;
        if let Some(el) = doc.select(&selector).next() {
            let text = el.text().collect::<Vec<_>>().join(" ");
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let text = text.trim_start_matches("Abstract").trim().to_string();
            if text.len() > 50 {
                return Some(text);
            }
        }
    }
    None
}

/// 一覧 JSON を論文にする．同じ題名 (口頭発表とポスターの重複) は 1 件にまとめる．
/// 本体は `parse_entries` を使うので，テストからだけ呼ばれる．
#[cfg(test)]
pub fn parse_papers(body: &str, host: &str, conf_id: &str, year: u16) -> Result<Vec<Paper>> {
    Ok(parse_entries(body, host, conf_id, year)?
        .into_iter()
        .map(|e| e.paper)
        .collect())
}

/// 一覧 JSON を論文と会議サイトの頁の組にする．
pub fn parse_entries(
    body: &str,
    host: &str,
    conf_id: &str,
    year: u16,
) -> Result<Vec<MiniconfPaper>> {
    let root: Value = serde_json::from_str(body).context("MiniConf data is not JSON")?;
    let items = root
        .get("results")
        .and_then(Value::as_array)
        .or_else(|| root.as_array())
        .context("MiniConf data has no `results` array")?;

    let mut seen = HashSet::new();
    let mut papers = Vec::new();
    for item in items {
        let title = text(item, "name");
        if title.is_empty() {
            continue;
        }
        // 一覧にはポスターと口頭発表のほか，基調講演などが混じることがある
        let event = text(item, "eventtype");
        if !event.is_empty() && event != "Poster" && event != "Oral" {
            continue;
        }
        let id = compute_id(&title);
        if !seen.insert(id.clone()) {
            continue;
        }
        let abstract_text = text(item, "abstract");
        let authors = item
            .get("authors")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|a| a.get("fullname").and_then(Value::as_str))
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let site_url = {
            let path = text(item, "virtualsite_url");
            if path.is_empty() || path.starts_with("http") {
                path
            } else {
                format!("{host}{path}")
            }
        };
        let url = non_empty(text(item, "paper_url")).unwrap_or_else(|| site_url.clone());
        let pdf_url = non_empty(text(item, "paper_pdf_url"));
        let track = track_of(&text(item, "sourceurl"));
        let decision = text(item, "decision");
        let categories = [track, non_empty(decision)].into_iter().flatten().collect();
        papers.push(MiniconfPaper {
            paper: Paper {
                id,
                conference: conf_id.to_string(),
                year,
                hash: compute_hash(&title, &abstract_text),
                title,
                authors,
                r#abstract: abstract_text,
                url,
                pdf_url,
                categories,
            },
            site_url,
        });
    }
    Ok(papers)
}

/// 要約を付け替えた論文 (ハッシュも作り直す)
pub fn with_abstract(mut paper: Paper, abstract_text: String) -> Paper {
    paper.hash = compute_hash(&paper.title, &abstract_text);
    paper.r#abstract = abstract_text;
    paper
}

fn text(item: &Value, key: &str) -> String {
    item.get(key)
        .and_then(Value::as_str)
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

fn non_empty(s: String) -> Option<String> {
    if s.trim().is_empty() { None } else { Some(s) }
}

/// `https://openreview.net/group?id=NeurIPS.cc/2025/Datasets_and_Benchmarks_Track` → `Datasets_and_Benchmarks_Track`
fn track_of(source_url: &str) -> Option<String> {
    let last = source_url.rsplit('/').next()?.trim();
    if last.is_empty() || last.contains('=') {
        None
    } else {
        Some(last.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"count": 4, "results": [
        {"id": 1, "name": "A  Paper", "abstract": "Some  abstract.", "authors": [{"fullname": "Ann Lee"}, {"fullname": "Bo Chen"}],
         "eventtype": "Poster", "decision": "Accept (Poster)", "sourceurl": "https://openreview.net/group?id=NeurIPS.cc/2025/Conference",
         "paper_url": "https://openreview.net/forum?id=abc", "paper_pdf_url": "https://openreview.net/pdf?id=abc", "virtualsite_url": "/virtual/2025/poster/1"},
        {"id": 2, "name": "A Paper", "eventtype": "Oral", "authors": []},
        {"id": 3, "name": "Keynote", "eventtype": "Invited Talk", "authors": []},
        {"id": 4, "name": "No Abstract Paper", "authors": [{"fullname": "Cy"}], "eventtype": "Poster",
         "sourceurl": "https://openreview.net/group?id=ICLR.cc/2026/Conference", "virtualsite_url": "/virtual/2026/poster/4"}
    ]}"#;

    #[test]
    fn parses_and_deduplicates() {
        let papers = parse_papers(SAMPLE, "https://neurips.cc", "neurips", 2025).unwrap();
        assert_eq!(papers.len(), 2);
        let p = &papers[0];
        assert_eq!(p.title, "A Paper");
        assert_eq!(p.r#abstract, "Some abstract.");
        assert_eq!(p.authors, vec!["Ann Lee", "Bo Chen"]);
        assert_eq!(p.url, "https://openreview.net/forum?id=abc");
        assert_eq!(
            p.pdf_url.as_deref(),
            Some("https://openreview.net/pdf?id=abc")
        );
        assert_eq!(p.categories, vec!["Conference", "Accept (Poster)"]);
        assert_eq!(p.id, compute_id("A Paper"));
    }

    #[test]
    fn keeps_papers_without_abstract_and_builds_site_url() {
        let papers = parse_papers(SAMPLE, "https://iclr.cc", "iclr", 2026).unwrap();
        let p = papers
            .iter()
            .find(|p| p.title == "No Abstract Paper")
            .unwrap();
        assert!(p.r#abstract.is_empty());
        assert_eq!(p.url, "https://iclr.cc/virtual/2026/poster/4");
        assert_eq!(p.pdf_url, None);
    }

    #[test]
    fn keeps_site_url() {
        let entries = parse_entries(SAMPLE, "https://iclr.cc", "iclr", 2026).unwrap();
        let e = entries
            .iter()
            .find(|e| e.paper.title == "No Abstract Paper")
            .unwrap();
        assert_eq!(e.site_url, "https://iclr.cc/virtual/2026/poster/4");
    }

    #[test]
    fn parses_site_abstract() {
        let html = r#"<div class="abstract-section"><h3 class="abstract-header">Abstract</h3>
            <div class="abstract-content"><div class="abstract-text collapsed" id="abstractText">
            <div class="abstract-text-inner"><p>Reinforcement learning from human feedback (RLHF) with proximal policy
            optimization is widely used but often yields less diverse outputs.</p></div></div></div></div>"#;
        let text = parse_site_abstract(html).unwrap();
        assert!(text.starts_with(
            "Reinforcement learning from human feedback (RLHF) with proximal policy optimization"
        ));
        assert!(parse_site_abstract("<html><body>nothing</body></html>").is_none());
    }

    #[test]
    fn rejects_non_json() {
        assert!(parse_papers("<html>", "https://iclr.cc", "iclr", 2026).is_err());
    }

    #[test]
    fn data_url_format() {
        assert_eq!(
            data_url("https://neurips.cc", "neurips", 2025),
            "https://neurips.cc/static/virtual/data/neurips-2025-orals-posters.json"
        );
    }
}
