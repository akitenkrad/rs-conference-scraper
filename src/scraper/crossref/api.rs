use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;

use crate::scraper::fetch_with_sleep;
use crate::types::{Paper, compute_id};

// ---------------------------------------------------------------------------
// Crossref REST API (`/journals/{ISSN}/works`) のレスポンス型
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct CrossrefResponse {
    pub message: Message,
}

#[derive(Debug, Deserialize)]
pub struct Message {
    pub items: Vec<Item>,
    /// 次のページを取るための cursor．`items` が空になったら止める
    #[serde(rename = "next-cursor")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Item {
    #[serde(rename = "DOI")]
    pub doi: Option<String>,
    #[serde(rename = "URL")]
    pub url: Option<String>,
    pub title: Option<Vec<String>>,
    pub author: Option<Vec<Author>>,
    /// JATS の XML 断片（`<jats:p>…</jats:p>` など）で返る
    pub r#abstract: Option<String>,
    pub published: Option<DateParts>,
    #[serde(rename = "published-print")]
    pub published_print: Option<DateParts>,
    #[serde(rename = "published-online")]
    pub published_online: Option<DateParts>,
    pub r#type: Option<String>,
    pub subject: Option<Vec<String>>,
    pub link: Option<Vec<Link>>,
    #[serde(rename = "container-title")]
    pub container_title: Option<Vec<String>>,
    pub issue: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Author {
    pub given: Option<String>,
    pub family: Option<String>,
    /// 団体著者など，given/family を持たないときの名前
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DateParts {
    /// `[[2024, 3, 1]]` の形．`[[null]]` のこともある
    #[serde(rename = "date-parts")]
    pub date_parts: Option<Vec<Vec<Option<i64>>>>,
}

#[derive(Debug, Deserialize)]
pub struct Link {
    #[serde(rename = "URL")]
    pub url: Option<String>,
    #[serde(rename = "content-type")]
    pub content_type: Option<String>,
}

// ---------------------------------------------------------------------------
// ヘルパー
// ---------------------------------------------------------------------------

/// Crossref への要求をプロセス全体で 1 本ずつにするための錠．
///
/// sync は誌を並行して処理するが，Crossref の公開プールは同時接続をごく少数しか許さず，
/// 8 誌を同時に引くと 429 が続いた (MYTASK-3730)．すべての `CrossrefScraper` で共有する．
static CROSSREF_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 1 ページの件数（Crossref の上限）
const PAGE_SIZE: u32 = 1000;

/// DBLP の予備取得でたどる最大ページ数．Crossref の異常な cursor で無限に回らないための上限
const MAX_FALLBACK_PAGES: usize = 10;

/// 論文として数える Crossref の type
const ACCEPTED_TYPE: &str = "journal-article";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkType {
    ProceedingsArticle,
    BookChapter,
}

impl WorkType {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::ProceedingsArticle => "proceedings-article",
            Self::BookChapter => "book-chapter",
        }
    }
}

/// `DateParts` から年を取り出す（`date-parts[0][0]`）
fn year_of(d: Option<&DateParts>) -> Option<u16> {
    let y = d?.date_parts.as_ref()?.first()?.first()?.as_ref()?;
    u16::try_from(*y).ok().filter(|y| *y > 0)
}

/// 年は `published` → `published-print` → `published-online` の順に見る．どれも無ければ 0
pub fn item_year(item: &Item) -> u16 {
    year_of(item.published.as_ref())
        .or_else(|| year_of(item.published_print.as_ref()))
        .or_else(|| year_of(item.published_online.as_ref()))
        .unwrap_or(0)
}

static TAG_RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"<[^>]*>").unwrap());
static WS_RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\s+").unwrap());
static TITLE_YEAR_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\b[0-9]{4}\b").unwrap());
/// 段落などの区切りのタグ．空白に置き換えて前後の語がつながらないようにする
static BLOCK_TAG_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)</?(?:jats:)?(?:p|title|sec|list|list-item|break|label|br)\b[^>]*>")
        .unwrap()
});
/// 要旨の先頭に付く «Abstract» などの見出し（`<jats:title>Abstract</jats:title>`）
static HEADING_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"(?is)^\s*<(?:jats:)?title[^>]*>\s*(?:abstract|summary)\s*[:.]?\s*</(?:jats:)?title>",
    )
    .unwrap()
});

/// 実体参照を平文に戻す（よく出るものと数値参照だけ）
fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    static ENTITY_RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"&(#[0-9]+|#[xX][0-9a-fA-F]+|[a-zA-Z]+);").unwrap());
    ENTITY_RE
        .replace_all(s, |caps: &regex::Captures| {
            let body = &caps[1];
            let decoded =
                if let Some(hex) = body.strip_prefix("#x").or_else(|| body.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                } else if let Some(dec) = body.strip_prefix('#') {
                    dec.parse::<u32>().ok().and_then(char::from_u32)
                } else {
                    match body {
                        "amp" => Some('&'),
                        "lt" => Some('<'),
                        "gt" => Some('>'),
                        "quot" => Some('"'),
                        "apos" => Some('\''),
                        "nbsp" => Some(' '),
                        _ => None,
                    }
                };
            decoded.map_or_else(|| caps[0].to_string(), |c| c.to_string())
        })
        .into_owned()
}

/// JATS / HTML のタグを除き，空白を 1 つにまとめた平文にする．
///
/// 段落などの区切りのタグは空白に置き換え（`</jats:p><jats:p>` で語がつながらないように），
/// `<jats:italic>` などの書式のタグは単に消す（語の途中に空白を入れないように）．
/// 要旨の先頭の «Abstract» 見出しは本文ではないので落とす．
pub fn strip_jats(s: &str) -> String {
    let without_heading = HEADING_RE.replace(s, " ");
    let blocks_spaced = BLOCK_TAG_RE.replace_all(&without_heading, " ");
    let without_tags = TAG_RE.replace_all(&blocks_spaced, "");
    let decoded = decode_entities(&without_tags);
    WS_RE.replace_all(decoded.trim(), " ").into_owned()
}

/// 題・著者名を平文にする．`<i>` などのタグを除き（空白にはしない），実体参照を戻し，
/// 改行を含む連続した空白を 1 つにまとめる
pub fn normalize_text(s: &str) -> String {
    let without_tags = TAG_RE.replace_all(s, "");
    let decoded = decode_entities(&without_tags);
    WS_RE.replace_all(decoded.trim(), " ").into_owned()
}

fn normalized_title_tokens(s: &str) -> Vec<String> {
    let plain = normalize_text(s);
    let without_acronym = strip_trailing_acronym(&plain);
    let mut normalized = String::with_capacity(without_acronym.len());
    for ch in without_acronym.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                normalized.push(lower);
            }
        } else {
            normalized.push(' ');
        }
    }
    normalized
        .split_whitespace()
        .map(ToString::to_string)
        .collect()
}

fn strip_trailing_acronym(s: &str) -> &str {
    let trimmed = s.trim();
    let Some(open) = trimmed.rfind('(') else {
        return trimmed;
    };
    if !trimmed.ends_with(')') {
        return trimmed;
    }
    let inside = &trimmed[open + 1..trimmed.len() - 1];
    let alphabetic: Vec<char> = inside.chars().filter(|ch| ch.is_alphabetic()).collect();
    let is_acronym = !alphabetic.is_empty()
        && alphabetic.iter().all(|ch| ch.is_uppercase())
        && inside.chars().count() <= 20
        && inside
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '/' | '&' | ' '));
    if is_acronym {
        trimmed[..open].trim_end()
    } else {
        trimmed
    }
}

fn is_ordinal(token: &str) -> bool {
    ["st", "nd", "rd", "th"].iter().any(|suffix| {
        token.strip_suffix(suffix).is_some_and(|digits| {
            !digits.is_empty() && digits.chars().all(|ch| ch.is_ascii_digit())
        })
    })
}

fn container_title_matches(title: &str, formal_name: &str, year: u16) -> bool {
    let title_tokens = normalized_title_tokens(title);
    let formal_tokens = normalized_title_tokens(formal_name);
    if formal_tokens.is_empty() || title_tokens.len() < formal_tokens.len() {
        return false;
    }
    let prefix_len = title_tokens.len() - formal_tokens.len();
    if title_tokens[prefix_len..] != formal_tokens {
        return false;
    }

    let year_string = year.to_string();
    title_tokens[..prefix_len].iter().all(|token| {
        matches!(
            token.as_str(),
            "proceedings" | "of" | "the" | "ieee" | "acm"
        ) || token == &year_string
            || is_ordinal(token)
    })
}

pub(crate) fn proceedings_title_matches(item: &Item, formal_name: &str, year: u16) -> bool {
    item.container_title.as_ref().is_some_and(|titles| {
        titles.iter().any(|title| {
            let plain_title = normalize_text(title);
            let title_years: Vec<u16> = TITLE_YEAR_RE
                .find_iter(&plain_title)
                .filter_map(|year_match| year_match.as_str().parse().ok())
                .collect();
            let year_matches = if title_years.is_empty() {
                item_year(item) == year
            } else {
                title_years.iter().all(|title_year| *title_year == year)
            };
            year_matches && container_title_matches(title, formal_name, year)
        })
    })
}

/// SHA256(title + abstract) でハッシュを計算（`OpenAlexScraper` と同じ）
fn compute_hash(title: &str, abstract_text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(title.as_bytes());
    hasher.update(abstract_text.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn author_name(a: &Author) -> Option<String> {
    let given = a.given.as_deref().unwrap_or("");
    let family = a.family.as_deref().unwrap_or("");
    let joined = normalize_text(&format!("{} {}", given, family));
    if !joined.is_empty() {
        return Some(joined);
    }
    a.name
        .as_deref()
        .map(normalize_text)
        .filter(|s| !s.is_empty())
}

/// Crossref の item を Paper に変換．論文でない type と題の無い item は捨てる
pub fn item_to_paper(item: &Item, conf_id: &str) -> Option<Paper> {
    item_to_paper_for_type(item, conf_id, ACCEPTED_TYPE)
}

/// Crossref の item を指定した type の Paper に変換する．
/// type が欠けた古い応答は，既存の論文誌取得との互換性のため受け入れる．
pub(crate) fn item_to_paper_for_type(
    item: &Item,
    conf_id: &str,
    accepted_type: &str,
) -> Option<Paper> {
    if item
        .r#type
        .as_deref()
        .is_some_and(|item_type| item_type != accepted_type)
    {
        return None;
    }

    // 題は改行・連続した空白・タグ・実体参照を正規化する．OpenAlex 由来の既存の行と題が
    // 変わっても，sync が DOI で照合するので二重には入らない (MYTASK-3730)
    let title = item
        .title
        .as_ref()
        .and_then(|ts| ts.first())
        .map(|t| normalize_text(t))
        .unwrap_or_default();
    if title.is_empty() {
        return None;
    }

    let authors: Vec<String> = item
        .author
        .as_ref()
        .map(|auths| auths.iter().filter_map(author_name).collect())
        .unwrap_or_default();

    let r#abstract = item
        .r#abstract
        .as_deref()
        .map(strip_jats)
        .unwrap_or_default();

    // OpenAlex 由来の行と同じく `https://doi.org/` ＋小文字の DOI にそろえる
    let url = item
        .doi
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| format!("https://doi.org/{}", d.to_lowercase()))
        .or_else(|| item.url.clone())
        .unwrap_or_default();

    let pdf_url = item
        .link
        .as_ref()
        .and_then(|ls| {
            ls.iter()
                .find(|l| l.content_type.as_deref() == Some("application/pdf"))
        })
        .and_then(|l| l.url.clone())
        .filter(|s| !s.is_empty());

    let categories = item.subject.clone().unwrap_or_default();

    let hash = compute_hash(&title, &r#abstract);

    Some(Paper {
        id: compute_id(&title),
        conference: conf_id.to_string(),
        year: item_year(item),
        title,
        authors,
        r#abstract,
        url,
        pdf_url,
        categories,
        hash,
    })
}

fn is_front_or_back_matter(item: &Item) -> bool {
    let title = item
        .title
        .as_ref()
        .and_then(|titles| titles.first())
        .map(|title| normalized_title_tokens(title).join(" "))
        .unwrap_or_default();
    matches!(
        title.as_str(),
        "frontmatter"
            | "front matter"
            | "backmatter"
            | "back matter"
            | "title page"
            | "copyright page"
            | "table of contents"
            | "contents"
            | "author index"
    )
}

fn fallback_item_to_paper(
    item: &Item,
    conf_id: &str,
    accepted_type: &str,
    year: u16,
) -> Option<Paper> {
    if item.r#type.as_deref() != Some(accepted_type)
        || doi_key(item).is_none()
        || is_front_or_back_matter(item)
    {
        return None;
    }
    let mut paper = item_to_paper_for_type(item, conf_id, accepted_type)?;
    paper.year = year;
    Some(paper)
}

/// 重複除去のキー（小文字の DOI）
fn doi_key(item: &Item) -> Option<String> {
    item.doi
        .as_deref()
        .map(|d| d.trim().to_lowercase())
        .filter(|d| !d.is_empty())
}

// ---------------------------------------------------------------------------
// 公開API
// ---------------------------------------------------------------------------

/// Crossref REST API の基底 URL
pub const CROSSREF_API_URL: &str = "https://api.crossref.org";

/// `filter` パラメータを組み立てる
pub fn build_filter(year: u16) -> String {
    format!(
        "from-pub-date:{y}-01-01,until-pub-date:{y}-12-31,type:{t}",
        y = year,
        t = ACCEPTED_TYPE
    )
}

fn build_fallback_filter(year: u16, until_year: u16, work_type: &str) -> String {
    format!("from-pub-date:{year}-01-01,until-pub-date:{until_year}-12-31,type:{work_type}")
}

async fn fetch_crossref_response(
    client: &reqwest::Client,
    url: &reqwest::Url,
    interval: Duration,
    context: &str,
) -> Result<CrossrefResponse> {
    let body = {
        let _guard = CROSSREF_LOCK.lock().await;
        fetch_with_sleep(client, url.as_str(), interval).await
    }
    .with_context(|| format!("Crossref fetch failed for {context}"))?;
    serde_json::from_str(&body).context("Failed to parse Crossref response")
}

pub(crate) async fn fetch_proceedings_for_year_at(
    client: &reqwest::Client,
    base_url: &str,
    conf_id: &str,
    formal_name: &str,
    work_type: WorkType,
    year: u16,
    interval: Duration,
) -> Result<Vec<Paper>> {
    let endpoint = format!("{}/works", base_url.trim_end_matches('/'));
    let until_year = year.saturating_add(1);
    let filter = build_fallback_filter(year, until_year, work_type.as_str());
    let mut cursor = "*".to_string();
    let mut seen_dois = HashSet::new();
    let mut papers = Vec::new();

    for page in 0..MAX_FALLBACK_PAGES {
        let mut url = reqwest::Url::parse(&endpoint).context("Failed to parse Crossref URL")?;
        url.query_pairs_mut()
            .append_pair("query.container-title", formal_name)
            .append_pair("filter", &filter)
            .append_pair("rows", &PAGE_SIZE.to_string())
            .append_pair("cursor", &cursor)
            .append_pair("sort", "score")
            .append_pair("order", "desc");
        let response = fetch_crossref_response(
            client,
            &url,
            interval,
            &format!("{} year {} page {}", conf_id, year, page + 1),
        )
        .await?;
        if response.message.items.is_empty() {
            return Ok(papers);
        }

        let last_matches = response
            .message
            .items
            .last()
            .is_some_and(|item| proceedings_title_matches(item, formal_name, year));
        for item in &response.message.items {
            if !proceedings_title_matches(item, formal_name, year) {
                continue;
            }
            let Some(doi) = doi_key(item) else {
                continue;
            };
            if let Some(paper) = fallback_item_to_paper(item, conf_id, work_type.as_str(), year)
                && seen_dois.insert(doi)
            {
                papers.push(paper);
            }
        }

        if !last_matches {
            return Ok(papers);
        }
        match response.message.next_cursor {
            Some(next) if !next.is_empty() => cursor = next,
            _ => return Ok(papers),
        }
    }

    bail!(
        "Crossref proceedings pagination limit ({}) reached for {} year {}",
        MAX_FALLBACK_PAGES,
        conf_id,
        year
    )
}

pub(crate) async fn fetch_issn_fallback_for_year_at(
    client: &reqwest::Client,
    base_url: &str,
    conf_id: &str,
    issn: &str,
    issue: Option<&str>,
    year: u16,
    interval: Duration,
) -> Result<Vec<Paper>> {
    let endpoint = format!("{}/journals/{}/works", base_url.trim_end_matches('/'), issn);
    let filter = build_fallback_filter(year, year, ACCEPTED_TYPE);
    let mut cursor = "*".to_string();
    let mut seen_dois = HashSet::new();
    let mut papers = Vec::new();

    for page in 0..MAX_FALLBACK_PAGES {
        let mut url = reqwest::Url::parse(&endpoint).context("Failed to parse Crossref URL")?;
        url.query_pairs_mut()
            .append_pair("filter", &filter)
            .append_pair("rows", &PAGE_SIZE.to_string())
            .append_pair("cursor", &cursor);
        let response = fetch_crossref_response(
            client,
            &url,
            interval,
            &format!("{} ISSN {} year {} page {}", conf_id, issn, year, page + 1),
        )
        .await?;
        if response.message.items.is_empty() {
            return Ok(papers);
        }

        for item in &response.message.items {
            if issue.is_some_and(|expected| {
                let expected = normalize_text(expected);
                item.issue
                    .as_deref()
                    .is_none_or(|actual| !normalize_text(actual).eq_ignore_ascii_case(&expected))
            }) {
                continue;
            }
            let Some(doi) = doi_key(item) else {
                continue;
            };
            if let Some(paper) = fallback_item_to_paper(item, conf_id, ACCEPTED_TYPE, year)
                && seen_dois.insert(doi)
            {
                papers.push(paper);
            }
        }

        match response.message.next_cursor {
            Some(next) if !next.is_empty() => cursor = next,
            _ => return Ok(papers),
        }
    }

    bail!(
        "Crossref ISSN pagination limit ({}) reached for {} year {}",
        MAX_FALLBACK_PAGES,
        conf_id,
        year
    )
}

/// 指定 ISSN 群・指定年の論文を Crossref から取得する．
///
/// ISSN ごとに `/journals/{ISSN}/works` を cursor でたどり，DOI（小文字）で重複を除く．
pub async fn fetch_papers_for_year(
    client: &reqwest::Client,
    issns: &[String],
    conf_id: &str,
    year: u16,
    interval: Duration,
) -> Result<Vec<Paper>> {
    fetch_papers_for_year_at(client, CROSSREF_API_URL, issns, conf_id, year, interval).await
}

/// `fetch_papers_for_year` の本体．基底 URL を差し替えられる（テストで wiremock に向けるため）．
pub(crate) async fn fetch_papers_for_year_at(
    client: &reqwest::Client,
    base_url: &str,
    issns: &[String],
    conf_id: &str,
    year: u16,
    interval: Duration,
) -> Result<Vec<Paper>> {
    let filter = build_filter(year);
    let mut seen_dois: HashSet<String> = HashSet::new();
    let mut papers = Vec::new();

    for issn in issns {
        let endpoint = format!("{}/journals/{}/works", base_url.trim_end_matches('/'), issn);
        let mut cursor = "*".to_string();
        loop {
            let mut url = reqwest::Url::parse(&endpoint).context("Failed to parse Crossref URL")?;
            url.query_pairs_mut()
                .append_pair("filter", &filter)
                .append_pair("rows", &PAGE_SIZE.to_string())
                .append_pair("cursor", &cursor);

            // 錠は取得後の待ち (`interval`) が終わるまで持つ．次の要求との間隔もプロセス全体で守るため
            let body = {
                let _guard = CROSSREF_LOCK.lock().await;
                fetch_with_sleep(client, url.as_str(), interval).await
            }
            .with_context(|| format!("Crossref fetch failed for ISSN {} year {}", issn, year))?;

            let resp: CrossrefResponse =
                serde_json::from_str(&body).context("Failed to parse Crossref response")?;

            if resp.message.items.is_empty() {
                break;
            }

            for item in &resp.message.items {
                if let Some(key) = doi_key(item)
                    && !seen_dois.insert(key)
                {
                    continue;
                }
                if let Some(p) = item_to_paper(item, conf_id) {
                    papers.push(p);
                }
            }

            match resp.message.next_cursor {
                Some(c) if !c.is_empty() => cursor = c,
                _ => break,
            }
        }
    }

    Ok(papers)
}

// ---------------------------------------------------------------------------
// テスト
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn item(json: &str) -> Item {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn year_prefers_published_then_print_then_online() {
        let all = item(
            r#"{"published": {"date-parts": [[2021, 5]]},
                "published-print": {"date-parts": [[2022, 1]]},
                "published-online": {"date-parts": [[2020, 12]]}}"#,
        );
        assert_eq!(item_year(&all), 2021);

        let print_and_online = item(
            r#"{"published-print": {"date-parts": [[2022, 1]]},
                "published-online": {"date-parts": [[2020, 12]]}}"#,
        );
        assert_eq!(item_year(&print_and_online), 2022);

        let online_only = item(r#"{"published-online": {"date-parts": [[2020, 12, 3]]}}"#);
        assert_eq!(item_year(&online_only), 2020);

        // `published` が `[[null]]` なら次に進む
        let null_published = item(
            r#"{"published": {"date-parts": [[null]]},
                "published-online": {"date-parts": [[2019]]}}"#,
        );
        assert_eq!(item_year(&null_published), 2019);

        assert_eq!(item_year(&item("{}")), 0);
    }

    #[test]
    fn strip_jats_removes_tags_heading_and_entities() {
        let raw = "<jats:title>Abstract</jats:title><jats:p>First <jats:italic>para</jats:italic>graph &amp; more.</jats:p>\n<jats:p>Second   paragraph.</jats:p>";
        assert_eq!(strip_jats(raw), "First paragraph & more. Second paragraph.");
        assert_eq!(
            strip_jats("<p>Plain &lt;x&gt; &#233;t&#xE9;</p>"),
            "Plain <x> été"
        );
        assert_eq!(strip_jats(""), "");
        // 見出しでない title は本文として残す
        assert_eq!(
            strip_jats("<jats:title>Background</jats:title><jats:p>Text.</jats:p>"),
            "Background Text."
        );
    }

    #[test]
    fn item_to_paper_fills_fields() {
        let it = item(
            r#"{
                "DOI": "10.1093/CYBSEC/TYAA001",
                "URL": "https://doi.org/10.1093/cybsec/tyaa001",
                "type": "journal-article",
                "title": ["  Cyber <i>insurance</i>  and   risk "],
                "author": [
                    {"given": "Jane", "family": "Doe"},
                    {"family": "Smith"},
                    {"name": "The   Consortium\n &amp; Co"}
                ],
                "abstract": "<jats:title>Abstract</jats:title><jats:p>We study risk.</jats:p>",
                "published": {"date-parts": [[2020, 4, 1]]},
                "subject": ["Computer Networks and Communications"],
                "link": [
                    {"URL": "https://example.com/full.xml", "content-type": "text/xml"},
                    {"URL": "https://example.com/full.pdf", "content-type": "application/pdf"}
                ]
            }"#,
        );
        let p = item_to_paper(&it, "jcybersec").unwrap();
        assert_eq!(p.title, "Cyber insurance and risk");
        assert_eq!(p.id, compute_id("Cyber insurance and risk"));
        assert_eq!(p.authors, vec!["Jane Doe", "Smith", "The Consortium & Co"]);
        assert_eq!(p.r#abstract, "We study risk.");
        assert_eq!(p.url, "https://doi.org/10.1093/cybsec/tyaa001");
        assert_eq!(p.pdf_url.as_deref(), Some("https://example.com/full.pdf"));
        assert_eq!(p.categories, vec!["Computer Networks and Communications"]);
        assert_eq!(p.year, 2020);
        assert_eq!(p.conference, "jcybersec");
        assert_eq!(p.hash.len(), 64);
    }

    #[test]
    fn normalize_text_collapses_whitespace_strips_tags_and_decodes_entities() {
        assert_eq!(
            normalize_text(
                "Feasibility Study of a Haptic-Based\n                    <i>Catch &amp; Heal</i> Game"
            ),
            "Feasibility Study of a Haptic-Based Catch & Heal Game"
        );
        assert_eq!(normalize_text("  A &lt;b&gt; <sup>1</sup> "), "A <b> 1");
        assert_eq!(
            normalize_text("Fran&#231;ois\tM&#xFC;ller"),
            "François Müller"
        );
        assert_eq!(normalize_text(""), "");
    }

    #[test]
    fn item_without_abstract_keeps_empty_abstract() {
        let it = item(
            r#"{"DOI": "10.1/x", "type": "journal-article", "title": ["No Abstract Here"],
                "published-print": {"date-parts": [[2018]]}}"#,
        );
        let p = item_to_paper(&it, "jms").unwrap();
        assert_eq!(p.r#abstract, "");
        assert!(p.authors.is_empty());
        assert!(p.pdf_url.is_none());
        assert_eq!(p.year, 2018);
    }

    #[test]
    fn item_to_paper_skips_other_types_and_empty_titles() {
        let other = item(r#"{"type": "journal-issue", "title": ["Issue 1"]}"#);
        assert!(item_to_paper(&other, "jms").is_none());
        let untitled = item(r#"{"type": "journal-article", "title": []}"#);
        assert!(item_to_paper(&untitled, "jms").is_none());
        let blank = item(r#"{"type": "journal-article", "title": ["  <i></i>\n "]}"#);
        assert!(item_to_paper(&blank, "jms").is_none());
    }

    #[test]
    fn item_falls_back_to_url_when_no_doi() {
        let it =
            item(r#"{"type": "journal-article", "title": ["T"], "URL": "https://example.com/t"}"#);
        assert_eq!(
            item_to_paper(&it, "jms").unwrap().url,
            "https://example.com/t"
        );
    }

    #[test]
    fn build_filter_covers_the_whole_year() {
        assert_eq!(
            build_filter(2024),
            "from-pub-date:2024-01-01,until-pub-date:2024-12-31,type:journal-article"
        );
    }

    #[test]
    fn proceedings_titles_match_known_crossref_forms_after_normalization() {
        let cases = [
            (
                "Proceedings of the 2026 ACM SIGSAC Conference on Computer and Communications Security",
                "ACM SIGSAC Conference on Computer and Communications Security",
            ),
            (
                "Proceedings of the 2026 ACM Internet Measurement Conference",
                "ACM Internet Measurement Conference",
            ),
            (
                "Proceedings of the 41st IEEE/ACM International Conference on Automated Software Engineering",
                "International Conference on Automated Software Engineering",
            ),
            (
                "2025 IEEE International Conference on Data Mining (ICDM)",
                "International Conference on Data Mining",
            ),
            (
                "2025 IEEE Annual Computer Security Applications Conference (ACSAC)",
                "Annual Computer Security Applications Conference",
            ),
            (
                "2025 Winter Simulation Conference (WSC)",
                "Winter Simulation Conference",
            ),
            (
                "Detection of Intrusions and Malware, and Vulnerability Assessment",
                "Detection of Intrusions and Malware, and Vulnerability Assessment",
            ),
            (
                "  PROCEEDINGS  of the 2026 ACM-SIGSAC Conference on Computer and Communications Security ",
                "acm sigsac conference on computer and communications security",
            ),
        ];

        for (container_title, formal_name) in cases {
            let year = if container_title.contains("2025") {
                2025
            } else {
                2026
            };
            let it = item(&format!(
                r#"{{"container-title":["<i>{container_title}</i>"],"published":{{"date-parts":[[{year}]]}}}}"#
            ));
            assert!(
                proceedings_title_matches(&it, formal_name, year),
                "{container_title}"
            );
        }
    }

    #[test]
    fn proceedings_titles_reject_similar_venues_companions_and_wrong_years() {
        let formal_name = "ACM SIGSAC Conference on Computer and Communications Security";
        for container_title in [
            "Proceedings of the ACM Asia Conference on Computer and Communications Security",
            "Proceedings of the 2026 ACM SIGSAC Conference on Computer and Communications Security Workshops",
            "Proceedings of the 2026 ACM SIGSAC Conference on Computer and Communications Security Companion",
            "Proceedings of the 2025 ACM SIGSAC Conference on Computer and Communications Security",
        ] {
            let it = item(&format!(
                r#"{{"container-title":["{container_title}"],"published":{{"date-parts":[[2026]]}}}}"#
            ));
            assert!(
                !proceedings_title_matches(&it, formal_name, 2026),
                "{container_title}"
            );
        }

        for (container_title, formal_name) in [
            (
                "Proceedings of the 48th International Conference on Software Engineering",
                "International Conference on Automated Software Engineering",
            ),
            (
                "2026 7th International Conference on Computer Vision and Data Mining (ICCVDM)",
                "International Conference on Data Mining",
            ),
        ] {
            let it = item(&format!(
                r#"{{"container-title":["{container_title}"],"published":{{"date-parts":[[2026]]}}}}"#
            ));
            assert!(!proceedings_title_matches(&it, formal_name, 2026));
        }
    }

    #[test]
    fn proceedings_title_uses_any_container_and_published_year_when_title_has_no_year() {
        let matching = item(
            r#"{"container-title":["Lecture Notes in Computer Science",
                "Detection of Intrusions and Malware, and Vulnerability Assessment"],
                "published":{"date-parts":[[2026]]}}"#,
        );
        assert!(proceedings_title_matches(
            &matching,
            "Detection of Intrusions and Malware, and Vulnerability Assessment",
            2026
        ));

        let wrong_published_year = item(
            r#"{"container-title":["Detection of Intrusions and Malware, and Vulnerability Assessment"],
                "published":{"date-parts":[[2027]]}}"#,
        );
        assert!(!proceedings_title_matches(
            &wrong_published_year,
            "Detection of Intrusions and Malware, and Vulnerability Assessment",
            2026
        ));

        let title_year_wins = item(
            r#"{"container-title":["2026 IEEE International Conference on Data Mining (ICDM)"],
                "published":{"date-parts":[[2027]]}}"#,
        );
        assert!(proceedings_title_matches(
            &title_year_wins,
            "International Conference on Data Mining",
            2026
        ));

        let wrong_year_in_acronym = item(
            r#"{"container-title":["IEEE International Conference on Data Mining (ICDM 2025)"],
                "published":{"date-parts":[[2026]]}}"#,
        );
        assert!(!proceedings_title_matches(
            &wrong_year_in_acronym,
            "International Conference on Data Mining",
            2026
        ));
    }

    fn crossref_page(items: &str, next_cursor: Option<&str>) -> String {
        let cursor = next_cursor
            .map(|cursor| format!(r#", "next-cursor":"{cursor}""#))
            .unwrap_or_default();
        format!(r#"{{"message":{{"items":[{items}]{cursor}}}}}"#)
    }

    fn proceedings_item(doi: &str, title: &str, container_title: &str, year: u16) -> String {
        format!(
            r#"{{"DOI":"{doi}","type":"proceedings-article","title":["{title}"],
                "container-title":["{container_title}"],
                "published":{{"date-parts":[[{year}]]}}}}"#
        )
    }

    #[tokio::test]
    async fn proceedings_fallback_follows_pages_and_stops_after_relevance_block() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let formal_name = "ACM Internet Measurement Conference";
        let matching_title = "Proceedings of the 2026 ACM Internet Measurement Conference";
        let page1 = crossref_page(
            &proceedings_item("10.1145/A", "Paper A", matching_title, 2026),
            Some("CURSOR-2"),
        );
        Mock::given(method("GET"))
            .and(path("/works"))
            .and(query_param("cursor", "*"))
            .and(query_param("rows", "1000"))
            .and(query_param(
                "filter",
                "from-pub-date:2026-01-01,until-pub-date:2027-12-31,type:proceedings-article",
            ))
            .and(query_param("sort", "score"))
            .and(query_param("order", "desc"))
            .respond_with(ResponseTemplate::new(200).set_body_string(page1))
            .expect(1)
            .mount(&server)
            .await;

        let page2 = crossref_page(
            &format!(
                "{},{}",
                proceedings_item("10.1145/B", "Paper B", matching_title, 2026),
                proceedings_item(
                    "10.1145/OTHER",
                    "Other Paper",
                    "Proceedings of the ACM Asia Conference on Computer and Communications Security",
                    2026,
                )
            ),
            Some("CURSOR-3"),
        );
        Mock::given(method("GET"))
            .and(path("/works"))
            .and(query_param("cursor", "CURSOR-2"))
            .respond_with(ResponseTemplate::new(200).set_body_string(page2))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/works"))
            .and(query_param("cursor", "CURSOR-3"))
            .respond_with(ResponseTemplate::new(200).set_body_string(crossref_page("", None)))
            .expect(0)
            .mount(&server)
            .await;

        let papers = fetch_proceedings_for_year_at(
            &reqwest::Client::new(),
            &server.uri(),
            "imc",
            formal_name,
            WorkType::ProceedingsArticle,
            2026,
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert_eq!(papers.len(), 2);
        assert!(papers.iter().all(|paper| paper.year == 2026));
        assert_eq!(papers[0].url, "https://doi.org/10.1145/a");
    }

    #[tokio::test]
    async fn proceedings_fallback_discards_front_matter_and_propagates_later_page_failure() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let container = "Proceedings of the 2026 ACM Internet Measurement Conference";
        let items = ["Frontmatter", "Front Matter", "Title Page"]
            .iter()
            .enumerate()
            .map(|(index, title)| {
                proceedings_item(&format!("10.1145/F{index}"), title, container, 2026)
            })
            .collect::<Vec<_>>()
            .join(",");
        Mock::given(method("GET"))
            .and(path("/works"))
            .and(query_param("cursor", "*"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(crossref_page(&items, Some("CURSOR-2"))),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/works"))
            .and(query_param("cursor", "CURSOR-2"))
            .respond_with(ResponseTemplate::new(400))
            .expect(1)
            .mount(&server)
            .await;

        let error = fetch_proceedings_for_year_at(
            &reqwest::Client::new(),
            &server.uri(),
            "imc",
            "ACM Internet Measurement Conference",
            WorkType::ProceedingsArticle,
            2026,
            Duration::ZERO,
        )
        .await
        .unwrap_err();
        assert!(format!("{error:#}").contains("Crossref"), "{error:#}");
    }

    #[tokio::test]
    async fn issn_fallback_filters_issue_and_uses_requested_year() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let items = r#"
            {"DOI":"10.1145/ISSTA","type":"journal-article","title":["ISSTA Paper"],
             "issue":"ISSTA","published":{"date-parts":[[2026]]}},
            {"DOI":"10.1145/FSE","type":"journal-article","title":["FSE Paper"],
             "issue":"FSE","published":{"date-parts":[[2026]]}}"#;
        Mock::given(method("GET"))
            .and(path("/journals/2994-970X/works"))
            .and(query_param("cursor", "*"))
            .and(query_param(
                "filter",
                "from-pub-date:2026-01-01,until-pub-date:2026-12-31,type:journal-article",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_string(crossref_page(items, None)))
            .expect(1)
            .mount(&server)
            .await;

        let papers = fetch_issn_fallback_for_year_at(
            &reqwest::Client::new(),
            &server.uri(),
            "issta",
            "2994-970X",
            Some("ISSTA"),
            2026,
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert_eq!(papers.len(), 1);
        assert_eq!(papers[0].title, "ISSTA Paper");
        assert_eq!(papers[0].year, 2026);
    }

    #[tokio::test]
    async fn proceedings_fallback_rejects_malformed_response() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/works"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"message":{}}"#))
            .expect(1)
            .mount(&server)
            .await;
        let result = fetch_proceedings_for_year_at(
            &reqwest::Client::new(),
            &server.uri(),
            "imc",
            "ACM Internet Measurement Conference",
            WorkType::ProceedingsArticle,
            2026,
            Duration::ZERO,
        )
        .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn proceedings_fallback_enforces_page_limit() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let item = proceedings_item(
            "10.1000/LOOP",
            "Looping Paper",
            "Proceedings of the 2026 ACM Internet Measurement Conference",
            2026,
        );
        Mock::given(method("GET"))
            .and(path("/works"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(crossref_page(&item, Some("LOOP"))),
            )
            .expect(MAX_FALLBACK_PAGES as u64)
            .mount(&server)
            .await;

        let error = fetch_proceedings_for_year_at(
            &reqwest::Client::new(),
            &server.uri(),
            "imc",
            "ACM Internet Measurement Conference",
            WorkType::ProceedingsArticle,
            2026,
            Duration::ZERO,
        )
        .await
        .unwrap_err();
        assert!(format!("{error:#}").contains("pagination limit"));
    }

    #[tokio::test]
    async fn proceedings_fallback_honors_book_chapter_type_and_drops_front_matter() {
        use wiremock::matchers::{method, path, query_param_contains};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let container = "Detection of Intrusions and Malware, and Vulnerability Assessment";
        let items = format!(
            r#"{{"DOI":"10.1007/FRONT","type":"book-chapter","title":["Front Matter"],
                 "container-title":["{container}"],"published":{{"date-parts":[[2026]]}}}},
                {{"DOI":"10.1007/PAPER","type":"book-chapter","title":["DIMVA Paper"],
                 "container-title":["{container}"],"published":{{"date-parts":[[2026]]}}}},
                {{"DOI":"10.1007/WRONG","type":"proceedings-article","title":["Wrong Type"],
                 "container-title":["{container}"],"published":{{"date-parts":[[2026]]}}}}"#
        );
        Mock::given(method("GET"))
            .and(path("/works"))
            .and(query_param_contains("filter", "type:book-chapter"))
            .respond_with(ResponseTemplate::new(200).set_body_string(crossref_page(&items, None)))
            .expect(1)
            .mount(&server)
            .await;

        let papers = fetch_proceedings_for_year_at(
            &reqwest::Client::new(),
            &server.uri(),
            "dimva",
            container,
            WorkType::BookChapter,
            2026,
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert_eq!(papers.len(), 1);
        assert_eq!(papers[0].title, "DIMVA Paper");
    }

    async fn mount(
        server: &wiremock::MockServer,
        issn: &str,
        cursor: &str,
        body: &str,
        times: u64,
    ) {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, ResponseTemplate};
        Mock::given(method("GET"))
            .and(path(format!("/journals/{}/works", issn)))
            .and(query_param("filter", build_filter(2020).as_str()))
            .and(query_param("rows", "1000"))
            .and(query_param("cursor", cursor))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .expect(times)
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn follows_next_cursor_until_items_are_empty() {
        let server = wiremock::MockServer::start().await;
        mount(
            &server,
            "2057-2085",
            "*",
            include_str!("fixtures/page1.json"),
            1,
        )
        .await;
        mount(
            &server,
            "2057-2085",
            "CURSOR-2",
            include_str!("fixtures/page2.json"),
            1,
        )
        .await;
        // 3 ページ目は空の items．`next-cursor` があっても，ここで止まる（4 ページ目は叩かない）
        mount(
            &server,
            "2057-2085",
            "CURSOR-3",
            include_str!("fixtures/empty.json"),
            1,
        )
        .await;
        mount(
            &server,
            "2057-2085",
            "CURSOR-4",
            include_str!("fixtures/page1.json"),
            0,
        )
        .await;

        let client = reqwest::Client::new();
        let papers = fetch_papers_for_year_at(
            &client,
            &server.uri(),
            &["2057-2085".to_string()],
            "jcybersec",
            2020,
            Duration::from_millis(0),
        )
        .await
        .unwrap();
        let titles: Vec<&str> = papers.iter().map(|p| p.title.as_str()).collect();
        // page1 の journal-issue は捨てる
        assert_eq!(titles, vec!["First Paper", "Second Paper", "Third Paper"]);
        assert!(papers.iter().all(|p| p.conference == "jcybersec"));
        // 要旨の無い item は空のまま
        assert_eq!(papers[1].r#abstract, "");
        assert_eq!(papers[0].r#abstract, "Abstract of the first paper.");
    }

    #[tokio::test]
    async fn dedupes_dois_across_issns_case_insensitively() {
        let server = wiremock::MockServer::start().await;
        mount(
            &server,
            "2057-2085",
            "*",
            include_str!("fixtures/print_issn.json"),
            1,
        )
        .await;
        mount(
            &server,
            "2057-2085",
            "P-2",
            include_str!("fixtures/empty.json"),
            1,
        )
        .await;
        mount(
            &server,
            "2057-2093",
            "*",
            include_str!("fixtures/electronic_issn.json"),
            1,
        )
        .await;
        mount(
            &server,
            "2057-2093",
            "E-2",
            include_str!("fixtures/empty.json"),
            1,
        )
        .await;

        let client = reqwest::Client::new();
        let papers = fetch_papers_for_year_at(
            &client,
            &server.uri(),
            &["2057-2085".to_string(), "2057-2093".to_string()],
            "jcybersec",
            2020,
            Duration::from_millis(0),
        )
        .await
        .unwrap();
        let mut dois: Vec<&str> = papers.iter().map(|p| p.url.as_str()).collect();
        dois.sort();
        assert_eq!(
            dois,
            vec![
                "https://doi.org/10.1093/cybsec/a",
                "https://doi.org/10.1093/cybsec/b",
                "https://doi.org/10.1093/cybsec/c",
            ]
        );
        // 先に引いた印刷版の ISSN 側の item が残る
        let a = papers.iter().find(|p| p.url.ends_with("/a")).unwrap();
        assert_eq!(a.title, "Paper A (print)");
    }
}
