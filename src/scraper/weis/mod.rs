//! WEIS (Workshop on the Economics of Information Security)．
//!
//! WEIS は DBLP に 2015 年までしか無く，予稿集も出さないので，各年の公式サイト
//! (`weis{年}.econinfosec.org`) のプログラムの頁から題名・著者・PDF を取る．
//! 頁の形は年ごとに違うが，論文はどれも «PDF へのリンクの文字列が題名，その後ろが著者» か
//! «`<li><strong>題名</strong>. 著者 (所属)</li>`» の形をしている．要約は頁に無いので，
//! `pdf_url` を入れておき `enrich` の PDF の段で補う．
//! 2024・2025 年のサイトは閉じていて (econinfosec.org に転送され，Wayback Machine にも無い) 取れない．

use anyhow::{Result, bail};
use async_trait::async_trait;
use scraper::{ElementRef, Html, Selector};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

use crate::conference::ConferenceScraper;
use crate::scraper::fetch_with_sleep;
use crate::types::{Paper, PaperListEntry, compute_id};

const DEFAULT_INTERVAL: Duration = Duration::from_millis(1500);

/// 年 → 論文の一覧がある頁．ここに無い年は取得元が無い
const PROGRAM_PAGES: &[(u16, &str)] = &[
    (2020, "https://weis2020.econinfosec.org/program/agenda/"),
    (2021, "https://weis2021.econinfosec.org/program/agenda/"),
    (
        2022,
        "https://weis2022.econinfosec.org/program/accepted-papers/",
    ),
    (2023, "https://weis2023.econinfosec.org/program/"),
    (2026, "https://weis2026.econinfosec.org/program/"),
];

pub struct WeisScraper {
    interval: Duration,
    paper_cache: Arc<RwLock<HashMap<String, Paper>>>,
}

impl WeisScraper {
    pub fn new() -> Self {
        Self {
            interval: DEFAULT_INTERVAL,
            paper_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }
}

impl Default for WeisScraper {
    fn default() -> Self {
        Self::new()
    }
}

fn program_page(year: u16) -> Option<&'static str> {
    PROGRAM_PAGES
        .iter()
        .find(|(y, _)| *y == year)
        .map(|(_, url)| *url)
}

#[async_trait]
impl ConferenceScraper for WeisScraper {
    fn id(&self) -> &str {
        "weis"
    }

    fn name(&self) -> &str {
        "WEIS"
    }

    fn backend_id(&self) -> &str {
        "econinfosec"
    }

    async fn fetch_years(&self, _client: &reqwest::Client) -> Result<Vec<u16>> {
        Ok(PROGRAM_PAGES.iter().map(|(y, _)| *y).collect())
    }

    async fn fetch_paper_list(
        &self,
        client: &reqwest::Client,
        year: u16,
    ) -> Result<Vec<PaperListEntry>> {
        let Some(url) = program_page(year) else {
            bail!("WEIS {year}: no program page is known (the 2024 and 2025 sites are offline)");
        };
        let html = fetch_with_sleep(client, url, self.interval).await?;
        let papers = parse_program(&html, url, year);
        if papers.is_empty() {
            bail!("WEIS {year}: no papers found on {url}");
        }
        let mut cache = self.paper_cache.write().await;
        let entries = papers
            .into_iter()
            .map(|paper| {
                let entry = PaperListEntry {
                    title: paper.title.clone(),
                    authors: paper.authors.clone(),
                    detail_url: paper.url.clone(),
                    track: None,
                };
                cache.insert(paper.id.clone(), paper);
                entry
            })
            .collect();
        Ok(entries)
    }

    async fn fetch_paper_detail(
        &self,
        _client: &reqwest::Client,
        entry: &PaperListEntry,
    ) -> Result<Paper> {
        match self.paper_cache.read().await.get(&compute_id(&entry.title)) {
            Some(paper) => Ok(paper.clone()),
            None => bail!("WEIS paper not found in cache: '{}'", entry.title),
        }
    }

    fn details_are_local(&self) -> bool {
        true
    }
}

fn compute_hash(title: &str, abstract_text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{}{}", title, abstract_text).as_bytes());
    format!("{:x}", hasher.finalize())
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn element_text(el: &ElementRef) -> String {
    squash(&el.text().collect::<Vec<_>>().join(" "))
}

/// 相対パスの PDF を頁の URL から絶対 URL にする
fn absolute(href: &str, page_url: &str) -> String {
    match reqwest::Url::parse(page_url).and_then(|base| base.join(href)) {
        Ok(u) => u.to_string(),
        Err(_) => href.to_string(),
    }
}

/// 題名の後ろの文字列から著者を取り出す．所属の括弧・賞の注記・区切りの記号を除く．
fn parse_authors(rest: &str) -> Vec<String> {
    let mut out = String::new();
    let mut depth = 0usize;
    for c in rest.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let out = out.replace('&', ",").replace(" and ", ",");
    out.split(',')
        .map(|s| s.trim().trim_start_matches(['.', ':', ';']).trim())
        .filter(|s| {
            !s.is_empty() && s.chars().any(char::is_alphabetic) && s.split_whitespace().count() <= 6
        })
        .map(str::to_string)
        .collect()
}

/// 題名らしいか (セッション名・休憩・パネルを除く)
fn looks_like_title(title: &str) -> bool {
    let words = title.split_whitespace().count();
    let lower = title.to_lowercase();
    words >= 3
        && !lower.starts_with("session")
        && !lower.starts_with("panel")
        && !lower.starts_with("keynote")
        && !lower.contains("coffee break")
}

/// プログラムの頁から論文を取り出す
pub fn parse_program(html: &str, page_url: &str, year: u16) -> Vec<Paper> {
    let doc = Html::parse_document(html);
    let blocks = Selector::parse("li, p").unwrap();
    let pdf_link = Selector::parse("a[href$='.pdf']").unwrap();
    let strong = Selector::parse("strong, b").unwrap();

    let mut seen = HashSet::new();
    let mut papers = Vec::new();
    for block in doc.select(&blocks) {
        let full = element_text(&block);
        // 論文の PDF へのリンクの文字列が題名 (2020・2021・2023・2026 年の形)
        let (title, pdf_url) = if let Some(a) = block.select(&pdf_link).find(|a| {
            a.value()
                .attr("href")
                .is_some_and(|h| h.contains("wp-content/uploads"))
        }) {
            let href = a.value().attr("href").unwrap_or_default();
            (element_text(&a), Some(absolute(href, page_url)))
        } else if block.value().name() == "li" {
            // `<li><strong>題名</strong>. 著者 (所属)</li>` (2022 年の形)
            match block.select(&strong).next() {
                Some(s) if full.starts_with(&element_text(&s)) => (element_text(&s), None),
                _ => continue,
            }
        } else {
            continue;
        };
        let title = title.trim().trim_end_matches(['.', ',']).trim().to_string();
        if !looks_like_title(&title) {
            continue;
        }
        let id = compute_id(&title);
        if !seen.insert(id.clone()) {
            continue;
        }
        let rest = full
            .find(&title)
            .map(|i| &full[i + title.len()..])
            .unwrap_or("");
        let authors = parse_authors(rest);
        let url = pdf_url.clone().unwrap_or_else(|| page_url.to_string());
        papers.push(Paper {
            id,
            conference: "weis".to_string(),
            year,
            hash: compute_hash(&title, ""),
            title,
            authors,
            r#abstract: String::new(),
            url,
            pdf_url,
            categories: vec![],
        });
    }
    papers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pdf_link_style_2021() {
        let html = r#"<ul><li><a href="https://weis2021.econinfosec.org/wp-content/uploads/sites/9/2021/06/weis21-chua.pdf"><em>Measuring the Deterioration of Trust on the Dark Web: Evidence from Operation Bayonet</em></a>, Scott Lee Chua</li>
        <li><a href="https://weis2021.econinfosec.org/wp-content/uploads/sites/9/2021/06/weis21-anderson.pdf"><em>Silicon Den: Cybercrime is Entrepreneurship</em></a>, Ross Anderson, Rainer Böhme, Richard Clayton, Ben Collier</li></ul>"#;
        let papers = parse_program(
            html,
            "https://weis2021.econinfosec.org/program/agenda/",
            2021,
        );
        assert_eq!(papers.len(), 2);
        assert_eq!(
            papers[1].title,
            "Silicon Den: Cybercrime is Entrepreneurship"
        );
        assert_eq!(
            papers[1].authors,
            vec![
                "Ross Anderson",
                "Rainer Böhme",
                "Richard Clayton",
                "Ben Collier"
            ]
        );
        assert!(
            papers[0]
                .pdf_url
                .as_deref()
                .unwrap()
                .ends_with("weis21-chua.pdf")
        );
    }

    #[test]
    fn parses_relative_pdf_and_bold_authors_2023() {
        let html = r#"<p><a href="/wp-content/uploads/sites/11/2023/06/weis23-clement.pdf"><i>M&amp;A Effect on Data Breaches in Hospitals: 2010-2022</i></a> (WEIS'23 Best Paper)<br> <b>Nan Clement</b></p>
        <p><a href="/wp-content/uploads/sites/11/2023/06/weis23-theriot.pdf"><i>Does Decomposing Losses Improve Our Understanding?</i></a><br> <b>Justin Theriot</b> &amp; Benjamin Gowan</p>"#;
        let papers = parse_program(html, "https://weis2023.econinfosec.org/program/", 2023);
        assert_eq!(papers.len(), 2);
        assert_eq!(
            papers[0].title,
            "M&A Effect on Data Breaches in Hospitals: 2010-2022"
        );
        assert_eq!(papers[0].authors, vec!["Nan Clement"]);
        assert_eq!(
            papers[0].pdf_url.as_deref(),
            Some(
                "https://weis2023.econinfosec.org/wp-content/uploads/sites/11/2023/06/weis23-clement.pdf"
            )
        );
        assert_eq!(papers[1].authors, vec!["Justin Theriot", "Benjamin Gowan"]);
    }

    #[test]
    fn parses_strong_title_style_2022() {
        let html = r#"<ul><li><strong>Characterising 0-Day Exploit Brokers</strong>. Daniel W Woods (<em>University of Innsbruck</em>), Matthias Dellago (<em>University of Innsbruck</em>), Andrew Simpson (<em>University of Oxford</em>)</li>
        <li><strong>Lunch</strong></li></ul>"#;
        let papers = parse_program(
            html,
            "https://weis2022.econinfosec.org/program/accepted-papers/",
            2022,
        );
        assert_eq!(papers.len(), 1);
        assert_eq!(papers[0].title, "Characterising 0-Day Exploit Brokers");
        assert_eq!(
            papers[0].authors,
            vec!["Daniel W Woods", "Matthias Dellago", "Andrew Simpson"]
        );
        assert_eq!(papers[0].pdf_url, None);
    }

    #[test]
    fn skips_sessions_and_duplicates() {
        let html = r#"<p><strong>Session 1: Cybercrime and Markets</strong></p>
        <ul><li><a href="/wp-content/uploads/a.pdf">A Long Enough Title Here</a><br>Ann Lee</li></ul>
        <p><a href="/wp-content/uploads/a.pdf">A Long Enough Title Here</a><br>Ann Lee</p>"#;
        let papers = parse_program(html, "https://weis2026.econinfosec.org/program/", 2026);
        assert_eq!(papers.len(), 1);
    }

    #[test]
    fn known_years() {
        assert!(program_page(2022).is_some());
        assert!(program_page(2024).is_none());
    }
}
