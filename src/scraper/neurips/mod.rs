pub mod abstract_page;
pub mod list;
pub mod years;

use anyhow::{Context, Result};
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::RwLock;

use crate::conference::ConferenceScraper;
use crate::types::{Paper, PaperListEntry, compute_id};

/// 予稿集サイトに本会議の回が無いときに使う，公式サイトの一覧 JSON (MiniConf)
const MINICONF_HOST: &str = "https://neurips.cc";

const DEFAULT_INTERVAL: Duration = Duration::from_millis(1500);

pub struct NeurIpsScraper {
    base_url: String,
    interval: Duration,
    /// 一覧 JSON から取った論文 (題名の ID → 論文)．詳細ページを取りに行かずにここから返す
    miniconf_cache: Arc<RwLock<HashMap<String, Paper>>>,
    /// 現在の年を一覧 JSON から取っているか (詳細の取得に通信が要らない)
    using_miniconf: Arc<AtomicBool>,
}

impl NeurIpsScraper {
    pub fn new() -> Self {
        Self {
            base_url: "https://papers.neurips.cc".to_string(),
            interval: DEFAULT_INTERVAL,
            miniconf_cache: Arc::new(RwLock::new(HashMap::new())),
            using_miniconf: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }
}

#[async_trait]
impl ConferenceScraper for NeurIpsScraper {
    fn id(&self) -> &str {
        "neurips"
    }

    fn name(&self) -> &str {
        "NeurIPS"
    }

    fn backend_id(&self) -> &str {
        "openreview"
    }

    async fn fetch_years(&self, client: &reqwest::Client) -> Result<Vec<u16>> {
        years::fetch_years(client, &self.base_url, self.interval).await
    }

    async fn fetch_paper_list(
        &self,
        client: &reqwest::Client,
        year: u16,
    ) -> Result<Vec<PaperListEntry>> {
        let entries = list::fetch_paper_list(client, &self.base_url, year, self.interval).await?;
        if has_main_track(&entries) {
            self.using_miniconf.store(false, Ordering::SeqCst);
            return Ok(entries);
        }
        // 予稿集サイトに本会議の回がまだ載っていない (2025 年は Creative AI の 64 件だけだった)．
        // 公式サイトの一覧 JSON に切り替える．
        tracing::info!(
            "NeurIPS {year}: proceedings site has no main-track papers ({} other entries); using {MINICONF_HOST}",
            entries.len()
        );
        let papers = crate::scraper::miniconf::fetch_papers(
            client,
            MINICONF_HOST,
            "neurips",
            year,
            self.id(),
            self.interval,
        )
        .await
        .with_context(|| format!("NeurIPS {year}: no main-track papers on the proceedings site"))?;
        let mut cache = self.miniconf_cache.write().await;
        let entries = papers
            .into_iter()
            .map(|paper| {
                let entry = PaperListEntry {
                    title: paper.title.clone(),
                    authors: paper.authors.clone(),
                    detail_url: paper.url.clone(),
                    track: paper.categories.first().cloned(),
                };
                cache.insert(paper.id.clone(), paper);
                entry
            })
            .collect();
        self.using_miniconf.store(true, Ordering::SeqCst);
        Ok(entries)
    }

    async fn fetch_paper_detail(
        &self,
        client: &reqwest::Client,
        entry: &PaperListEntry,
    ) -> Result<Paper> {
        if let Some(paper) = self
            .miniconf_cache
            .read()
            .await
            .get(&compute_id(&entry.title))
        {
            return Ok(paper.clone());
        }
        let year = extract_year_from_url(&entry.detail_url).unwrap_or(0);
        abstract_page::fetch_paper_detail(client, entry, self.id(), year, self.interval).await
    }

    fn details_are_local(&self) -> bool {
        self.using_miniconf.load(Ordering::SeqCst)
    }
}

/// 予稿集サイトの一覧に本会議 (Conference トラック) の論文があるか
fn has_main_track(entries: &[PaperListEntry]) -> bool {
    entries.iter().any(|e| {
        e.track.as_deref() == Some("Conference") && e.detail_url.contains("-Abstract-Conference")
    }) || entries.iter().any(|e| {
        e.track.as_deref() == Some("Conference") && e.detail_url.ends_with("-Abstract.html")
    })
}

fn extract_year_from_url(url: &str) -> Option<u16> {
    // URL pattern: .../paper_files/paper/{YEAR}/hash/...
    let parts: Vec<&str> = url.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        if *part == "paper"
            && let Some(next) = parts.get(i + 1)
            && let Ok(year) = next.parse::<u16>()
            && (1980..=2030).contains(&year)
        {
            return Some(year);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(url: &str, track: &str) -> PaperListEntry {
        PaperListEntry {
            title: "t".to_string(),
            authors: vec![],
            detail_url: url.to_string(),
            track: Some(track.to_string()),
        }
    }

    #[test]
    fn test_has_main_track() {
        let base = "https://papers.neurips.cc/paper_files/paper";
        // 2025 年の予稿集サイトは Creative AI だけ (list.rs は Datasets 以外を Conference と見なす)
        let creative_only = vec![entry(
            &format!("{base}/2025/hash/a-Abstract-Creative_AI_Track.html"),
            "Conference",
        )];
        assert!(!has_main_track(&creative_only));
        let main = vec![entry(
            &format!("{base}/2024/hash/b-Abstract-Conference.html"),
            "Conference",
        )];
        assert!(has_main_track(&main));
        let old = vec![entry(
            &format!("{base}/2019/hash/c-Abstract.html"),
            "Conference",
        )];
        assert!(has_main_track(&old));
        assert!(!has_main_track(&[]));
    }

    #[test]
    fn test_extract_year_from_url() {
        assert_eq!(
            extract_year_from_url(
                "https://papers.neurips.cc/paper_files/paper/2023/hash/abc-Abstract.html"
            ),
            Some(2023)
        );
        assert_eq!(
            extract_year_from_url("https://papers.neurips.cc/paper_files/paper/1987/hash/xyz.html"),
            Some(1987)
        );
        assert_eq!(extract_year_from_url("https://example.com/no-year"), None);
    }
}
