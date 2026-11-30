use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::time::Duration;

use crate::scraper::fetch_with_sleep;
use crate::types::{Paper, compute_id};

use super::api::{clean_title, compute_hash};

// ---------------------------------------------------------------------------
// DBLP SPARQL エンドポイント（主の取得元）
// ---------------------------------------------------------------------------
//
// 2026-10 から dblp.org の通常のページ・Search API・XML はボットの確認画面（Anubis）を
// 返すようになった．公式の SPARQL エンドポイントは確認画面を出さないので，こちらを主に使う
// （MYTASK-3417）．`dblp:publishedInStream` × `dblp:yearOfEvent` × `dblp:Inproceedings`
// で引いた件数は，これまで Search API で入れた年の件数と一致することを確認している
// （KDD 2024: 642，ESORICS 2024: 150 など）．

pub const SPARQL_ENDPOINT: &str = "https://sparql.dblp.org/sparql";

/// 年は «開催年»（`dblp:yearOfEvent`）で引く．出版年は LNCS 系で開催の翌年にずれる
/// （ESORICS 2025 の本会議録は 2026 年刊）ので，学会 × 年の目次には合わない．
/// 開催年の無い論文に限り出版年で引く．
///
/// 1 論文につき «著者の数» 行が返る（著者がいなければ 1 行）．
/// 集約（GROUP_CONCAT）はエンドポイント側で遅い（S&P 2026 で 26 秒）ので，平たい行で受けて手元でまとめる．
pub(crate) fn build_query(dblp_key: &str, year: u16) -> Result<String> {
    validate_key("stream key", dblp_key)?;
    Ok(format!(
        r#"PREFIX dblp: <https://dblp.org/rdf/schema#>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
SELECT ?paper ?title ?doc ?ord ?name WHERE {{
  ?paper a dblp:Inproceedings ;
         dblp:publishedInStream <https://dblp.org/streams/conf/{key}> ;
         dblp:title ?title .
{tail}"#,
        key = dblp_key,
        tail = query_tail(year),
    ))
}

/// 本会議録の巻とみなす，`{year}` の後ろに付くサフィックス（分冊の年に対応する）．
///
/// ICSE 2015 は `conf/icse/2015-1` と `2015-2`，AAAI 1986 は `conf/aaai/1986-1` のように
/// 本会議録が分冊になっている年がある．`conf/{key}/{year}` だけに一致させるとその年が 0 件になる．
const SPLIT_VOLUME_SUFFIXES: [&str; 5] = ["", "-1", "-2", "-3", "-4"];

/// 本会議録だけに絞るときの条件
#[derive(Debug, Clone, Default)]
pub(crate) struct MainProceedingsFilter {
    /// 会議録のレコードのキー（`conf/{key}/{year}` の `{key}`）．空なら stream のキーだけを使う
    pub proceedings_keys: Vec<String>,
    /// 分冊のサフィックスに加えて本会議録とみなす巻のサフィックス（例: ICSE の `seis`）
    pub extra_volume_suffixes: Vec<String>,
    /// 会議の stream に属する論文誌の論文（`dblp:Article`）も含める．
    /// 値は論文誌の stream のキー（`journals/{key}` の `{key}`．例: FSE・ISSTA の `pacmse`，CSCW の `pacmhci`）
    pub journal_articles: Vec<String>,
}

#[cfg(test)]
pub(crate) fn build_main_proceedings_query(dblp_key: &str, year: u16) -> Result<String> {
    build_main_proceedings_query_with(dblp_key, year, &MainProceedingsFilter::default())
}

/// 本会議録だけに絞るクエリ．`publishedAsPartOf` の一致は `VALUES ?vol { … }` で書く
/// （REGEX の FILTER はエンドポイント側で遅い）．
pub(crate) fn build_main_proceedings_query_with(
    dblp_key: &str,
    year: u16,
    filter: &MainProceedingsFilter,
) -> Result<String> {
    validate_key("stream key", dblp_key)?;
    let default_keys = [dblp_key.to_string()];
    let keys: &[String] = if filter.proceedings_keys.is_empty() {
        &default_keys
    } else {
        &filter.proceedings_keys
    };
    for key in keys {
        validate_key("proceedings key", key)?;
    }
    for suffix in &filter.extra_volume_suffixes {
        validate_key("volume suffix", suffix)?;
    }
    for journal in &filter.journal_articles {
        validate_key("journal key", journal)?;
    }

    let mut volumes = Vec::new();
    for key in keys {
        let suffixes = SPLIT_VOLUME_SUFFIXES
            .iter()
            .copied()
            .chain(filter.extra_volume_suffixes.iter().map(String::as_str));
        for suffix in suffixes {
            let iri = format!("<https://dblp.org/rec/conf/{key}/{year}{suffix}>");
            if !volumes.contains(&iri) {
                volumes.push(iri);
            }
        }
    }

    let stream = format!("<https://dblp.org/streams/conf/{dblp_key}>");
    let pattern = if !filter.journal_articles.is_empty() {
        let values = volumes
            .iter()
            .map(|v| format!("      {v}\n"))
            .collect::<String>();
        // 論文誌ごとに Article の分岐を 1 つ足す（同じキーは 1 度だけ）
        let mut journals: Vec<&str> = Vec::new();
        for journal in &filter.journal_articles {
            if !journals.contains(&journal.as_str()) {
                journals.push(journal);
            }
        }
        let articles = journals
            .iter()
            .map(|journal| {
                format!(
                    r#"  UNION
  {{
    ?paper a dblp:Article ;
           dblp:publishedInStream <https://dblp.org/streams/journals/{journal}> .
  }}
"#
                )
            })
            .collect::<String>();
        format!(
            r#"  ?paper dblp:publishedInStream {stream} ;
         dblp:title ?title .
  {{
    VALUES ?vol {{
{values}    }}
    ?paper a dblp:Inproceedings ;
           dblp:publishedAsPartOf ?vol .
  }}
{articles}"#
        )
    } else {
        let values = volumes
            .iter()
            .map(|v| format!("    {v}\n"))
            .collect::<String>();
        format!(
            r#"  VALUES ?vol {{
{values}  }}
  ?paper a dblp:Inproceedings ;
         dblp:publishedInStream {stream} ;
         dblp:publishedAsPartOf ?vol ;
         dblp:title ?title .
"#
        )
    };
    Ok(format!(
        r#"PREFIX dblp: <https://dblp.org/rdf/schema#>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
SELECT ?paper ?title ?doc ?ord ?name WHERE {{
{pattern}{tail}"#,
        tail = query_tail(year),
    ))
}

/// 年の条件と，DOI・著者の OPTIONAL（クエリの末尾．`}` まで含む）
fn query_tail(year: u16) -> String {
    format!(
        r#"  {{ ?paper dblp:yearOfEvent "{year}"^^xsd:gYear }}
  UNION
  {{ ?paper dblp:yearOfPublication "{year}"^^xsd:gYear .
     FILTER NOT EXISTS {{ ?paper dblp:yearOfEvent ?event }} }}
  OPTIONAL {{ ?paper dblp:primaryDocumentPage ?doc }}
  OPTIONAL {{ ?paper dblp:hasSignature ?sig .
             ?sig dblp:signatureOrdinal ?ord ;
                  dblp:signatureDblpName ?name . }}
}}"#
    )
}

/// IRI に埋め込むキー・サフィックスは英数字と `-`・`_` だけを許す
fn validate_key(kind: &str, key: &str) -> Result<()> {
    if key.is_empty()
        || !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("invalid DBLP {}: {:?}", kind, key);
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct SparqlResponse {
    results: SparqlResults,
    #[serde(default)]
    meta: Option<SparqlMeta>,
}

#[derive(Debug, Deserialize)]
struct SparqlResults {
    bindings: Vec<BTreeMap<String, SparqlValue>>,
}

#[derive(Debug, Deserialize)]
struct SparqlValue {
    value: String,
}

#[derive(Debug, Deserialize)]
struct SparqlMeta {
    #[serde(rename = "result-size-total")]
    result_size_total: Option<u64>,
}

#[derive(Default)]
struct Row {
    title: String,
    docs: Vec<String>,
    authors: BTreeMap<u32, String>,
}

/// SPARQL の JSON 応答を論文の一覧にする．
///
/// - 論文（`?paper`）ごとに行をまとめ，著者は `signatureOrdinal` の順に並べる
/// - URL は `primaryDocumentPage`（複数あれば辞書順で最小のもの），無ければ DBLP のレコード URL
/// - 返る順は論文の IRI 順（実行ごとに変わらない）
pub(crate) fn parse_response(body: &str, conf_id: &str, year: u16) -> Result<Vec<Paper>> {
    let resp: SparqlResponse =
        serde_json::from_str(body).context("DBLP SPARQL response is not SPARQL JSON")?;

    let rows = resp.results.bindings.len() as u64;
    if let Some(total) = resp.meta.and_then(|m| m.result_size_total)
        && total > rows
    {
        bail!(
            "DBLP SPARQL response truncated: {} of {} rows returned",
            rows,
            total
        );
    }

    let mut papers: BTreeMap<String, Row> = BTreeMap::new();
    for b in &resp.results.bindings {
        let (Some(iri), Some(title)) = (b.get("paper"), b.get("title")) else {
            continue;
        };
        let row = papers.entry(iri.value.clone()).or_default();
        if row.title.is_empty() {
            row.title = title.value.clone();
        }
        if let Some(doc) = b.get("doc")
            && !row.docs.contains(&doc.value)
        {
            row.docs.push(doc.value.clone());
        }
        if let (Some(ord), Some(name)) = (b.get("ord"), b.get("name"))
            && let Ok(ord) = ord.value.trim().parse::<u32>()
        {
            row.authors.entry(ord).or_insert_with(|| name.value.clone());
        }
    }

    let mut out = Vec::with_capacity(papers.len());
    for (iri, row) in papers {
        let title = clean_title(&row.title);
        if title.is_empty() {
            continue;
        }
        let url = row.docs.iter().min().cloned().unwrap_or(iri);
        let abstract_text = String::new(); // DBLP はアブストラクトを提供しない
        out.push(Paper {
            id: compute_id(&title),
            conference: conf_id.to_string(),
            year,
            title: title.clone(),
            authors: row.authors.into_values().collect(),
            r#abstract: abstract_text.clone(),
            url,
            pdf_url: None,
            categories: vec![],
            hash: compute_hash(&title, &abstract_text),
        });
    }
    Ok(out)
}

/// SPARQL エンドポイントから指定年の論文を取得する
pub async fn fetch_papers_for_year(
    client: &reqwest::Client,
    endpoint: &str,
    dblp_key: &str,
    conf_id: &str,
    year: u16,
    interval: Duration,
) -> Result<Vec<Paper>> {
    let query = build_query(dblp_key, year)?;
    fetch_papers_for_year_with_query(client, endpoint, conf_id, year, interval, query).await
}

pub(crate) async fn fetch_main_proceedings_papers_for_year(
    client: &reqwest::Client,
    endpoint: &str,
    dblp_key: &str,
    filter: &MainProceedingsFilter,
    conf_id: &str,
    year: u16,
    interval: Duration,
) -> Result<Vec<Paper>> {
    let query = build_main_proceedings_query_with(dblp_key, year, filter)?;
    fetch_papers_for_year_with_query(client, endpoint, conf_id, year, interval, query).await
}

async fn fetch_papers_for_year_with_query(
    client: &reqwest::Client,
    endpoint: &str,
    conf_id: &str,
    year: u16,
    interval: Duration,
    query: String,
) -> Result<Vec<Paper>> {
    let url = reqwest::Url::parse_with_params(endpoint, &[("query", query.as_str())])
        .with_context(|| format!("invalid SPARQL endpoint: {}", endpoint))?;
    let body = fetch_with_sleep(client, url.as_str(), interval)
        .await
        .with_context(|| format!("DBLP SPARQL query failed for {} {}", conf_id, year))?;
    parse_response(&body, conf_id, year)
        .with_context(|| format!("DBLP SPARQL response unusable for {} {}", conf_id, year))
}

// ---------------------------------------------------------------------------
// テスト
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(paper: &str, title: &str, doc: Option<&str>, author: Option<(u32, &str)>) -> String {
        let mut fields = vec![
            format!(r#""paper": {{"type": "uri", "value": "{}"}}"#, paper),
            format!(r#""title": {{"type": "literal", "value": "{}"}}"#, title),
        ];
        if let Some(d) = doc {
            fields.push(format!(r#""doc": {{"type": "uri", "value": "{}"}}"#, d));
        }
        if let Some((o, n)) = author {
            fields.push(format!(
                r#""ord": {{"type": "literal", "datatype": "http://www.w3.org/2001/XMLSchema#int", "value": "{}"}}"#,
                o
            ));
            fields.push(format!(
                r#""name": {{"type": "literal", "value": "{}"}}"#,
                n
            ));
        }
        format!("{{{}}}", fields.join(", "))
    }

    fn response(bindings: &[String], total: Option<usize>) -> String {
        let meta = total
            .map(|t| {
                format!(
                    r#", "meta": {{"query-time-ms": 5, "result-size-total": {}}}"#,
                    t
                )
            })
            .unwrap_or_default();
        format!(
            r#"{{"head": {{"vars": ["paper", "title", "doc", "ord", "name"]}}, "results": {{"bindings": [{}]}}{}}}"#,
            bindings.join(", "),
            meta
        )
    }

    #[test]
    fn query_targets_stream_year_and_inproceedings() {
        let q = build_query("kdd", 2026).unwrap();
        assert!(q.contains("<https://dblp.org/streams/conf/kdd>"), "{}", q);
        assert!(q.contains(r#"dblp:yearOfEvent "2026"^^xsd:gYear"#), "{}", q);
        // 開催年の無い論文に限って出版年で引く
        assert!(
            q.contains(r#"dblp:yearOfPublication "2026"^^xsd:gYear"#),
            "{}",
            q
        );
        assert!(
            q.contains("FILTER NOT EXISTS { ?paper dblp:yearOfEvent ?event }"),
            "{}",
            q
        );
        assert!(q.contains("a dblp:Inproceedings"), "{}", q);
    }

    #[test]
    fn main_proceedings_query_filters_by_proceedings_record() {
        let q = build_main_proceedings_query("uss", 2008).unwrap();
        assert!(q.contains("dblp:publishedAsPartOf ?vol"), "{}", q);
        assert!(
            q.contains("<https://dblp.org/rec/conf/uss/2008>"),
            "{}",
            q
        );
        assert!(q.contains("a dblp:Inproceedings"), "{}", q);
        assert!(!q.contains("dblp:Article"), "{}", q);
        assert!(!q.contains("FILTER REGEX"), "{}", q);
    }

    /// `VALUES ?vol { … }` に並んだ IRI を順に取り出す
    fn volumes(q: &str) -> Vec<&str> {
        let start = q.find("VALUES ?vol {").expect("no VALUES") + "VALUES ?vol {".len();
        let end = start + q[start..].find('}').unwrap();
        q[start..end].split_whitespace().collect()
    }

    #[test]
    fn main_proceedings_query_accepts_split_volumes() {
        // ICSE 2015 の本会議録は `conf/icse/2015-1` と `2015-2` に分かれている
        let q = build_main_proceedings_query("icse", 2015).unwrap();
        assert_eq!(
            volumes(&q),
            vec![
                "<https://dblp.org/rec/conf/icse/2015>",
                "<https://dblp.org/rec/conf/icse/2015-1>",
                "<https://dblp.org/rec/conf/icse/2015-2>",
                "<https://dblp.org/rec/conf/icse/2015-3>",
                "<https://dblp.org/rec/conf/icse/2015-4>",
            ]
        );
        // 既定の会議 (AAAI 1986 など) にも効く
        let q = build_main_proceedings_query("aaai", 1986).unwrap();
        assert!(volumes(&q).contains(&"<https://dblp.org/rec/conf/aaai/1986-1>"));
    }

    #[test]
    fn main_proceedings_query_lists_every_proceedings_key() {
        let filter = MainProceedingsFilter {
            proceedings_keys: vec!["saner".to_string(), "wcre".to_string()],
            ..Default::default()
        };
        let q = build_main_proceedings_query_with("saner", 2020, &filter).unwrap();
        let vols = volumes(&q);
        assert_eq!(vols.len(), 10, "{}", q);
        assert_eq!(vols[0], "<https://dblp.org/rec/conf/saner/2020>");
        assert_eq!(vols[5], "<https://dblp.org/rec/conf/wcre/2020>");
        assert!(vols.contains(&"<https://dblp.org/rec/conf/wcre/2020-2>"));
        // stream は会議のキーのまま
        assert!(q.contains("<https://dblp.org/streams/conf/saner>"), "{}", q);
        assert!(!q.contains("streams/conf/wcre"), "{}", q);
    }

    #[test]
    fn main_proceedings_query_adds_extra_volume_suffixes() {
        let filter = MainProceedingsFilter {
            extra_volume_suffixes: vec!["seis".to_string()],
            ..Default::default()
        };
        let q = build_main_proceedings_query_with("icse", 2020, &filter).unwrap();
        let vols = volumes(&q);
        assert_eq!(vols.len(), 6, "{}", q);
        assert_eq!(vols[5], "<https://dblp.org/rec/conf/icse/2020seis>");
        // companion や NIER は入れない
        assert!(!q.contains("2020c>"), "{}", q);
        assert!(!q.contains("2020nier>"), "{}", q);
    }

    #[test]
    fn main_proceedings_query_with_pacmse_unions_articles() {
        let filter = MainProceedingsFilter {
            journal_articles: vec!["pacmse".to_string()],
            ..Default::default()
        };
        let q = build_main_proceedings_query_with("sigsoft", 2025, &filter).unwrap();
        // どちらの分岐も会議の stream に属する
        assert!(
            q.contains(
                "?paper dblp:publishedInStream <https://dblp.org/streams/conf/sigsoft> ;"
            ),
            "{}",
            q
        );
        // 会議録の分岐: Inproceedings かつ本会議録の巻
        assert!(
            q.contains("?paper a dblp:Inproceedings ;\n           dblp:publishedAsPartOf ?vol ."),
            "{}",
            q
        );
        // 論文誌の分岐: Article かつ PACMSE の stream．巻の条件は課さない
        let article = q
            .split("UNION")
            .find(|part| part.contains("dblp:Article"))
            .expect("no Article branch");
        assert!(
            article.contains("dblp:publishedInStream <https://dblp.org/streams/journals/pacmse>"),
            "{}",
            q
        );
        assert!(!article.contains("publishedAsPartOf"), "{}", q);
        // 年は出版年でも拾う (PACMSE の論文には開催年が無い)
        assert!(
            q.contains(r#"dblp:yearOfPublication "2025"^^xsd:gYear"#),
            "{}",
            q
        );
        assert_eq!(volumes(&q).len(), 5, "{}", q);
    }

    #[test]
    fn main_proceedings_query_rejects_unsafe_keys_and_suffixes() {
        for bad in ["", "sp> } #", "a b", "sp\"", "../x"] {
            assert!(
                build_main_proceedings_query(bad, 2024).is_err(),
                "accepted stream key {:?}",
                bad
            );
            let keys = MainProceedingsFilter {
                proceedings_keys: vec!["saner".to_string(), bad.to_string()],
                ..Default::default()
            };
            assert!(
                build_main_proceedings_query_with("saner", 2024, &keys).is_err(),
                "accepted proceedings key {:?}",
                bad
            );
            let suffixes = MainProceedingsFilter {
                extra_volume_suffixes: vec![bad.to_string()],
                ..Default::default()
            };
            assert!(
                build_main_proceedings_query_with("icse", 2024, &suffixes).is_err(),
                "accepted volume suffix {:?}",
                bad
            );
        }
    }

    #[test]
    fn article_rows_parse_like_inproceedings() {
        // PACMSE の論文 (dblp:Article) も同じ形の行で返り，同じく Paper になる
        let p = "https://dblp.org/rec/journals/pacmse/SmithJ25";
        let body = response(
            &[
                binding(
                    p,
                    "An FSE Paper.",
                    Some("https://doi.org/10.1145/3715001"),
                    Some((2, "Jones")),
                ),
                binding(
                    p,
                    "An FSE Paper.",
                    Some("https://doi.org/10.1145/3715001"),
                    Some((1, "Smith")),
                ),
            ],
            Some(2),
        );
        let papers = parse_response(&body, "fse", 2025).unwrap();
        assert_eq!(papers.len(), 1);
        assert_eq!(papers[0].title, "An FSE Paper");
        assert_eq!(papers[0].authors, vec!["Smith", "Jones"]);
        assert_eq!(papers[0].url, "https://doi.org/10.1145/3715001");
        assert_eq!(papers[0].conference, "fse");
        assert_eq!(papers[0].year, 2025);
    }

    #[test]
    fn default_query_remains_byte_for_byte_unchanged() {
        let q = build_query("uss", 2008).unwrap();
        assert_eq!(
            q,
            r#"PREFIX dblp: <https://dblp.org/rdf/schema#>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
SELECT ?paper ?title ?doc ?ord ?name WHERE {
  ?paper a dblp:Inproceedings ;
         dblp:publishedInStream <https://dblp.org/streams/conf/uss> ;
         dblp:title ?title .
  { ?paper dblp:yearOfEvent "2008"^^xsd:gYear }
  UNION
  { ?paper dblp:yearOfPublication "2008"^^xsd:gYear .
     FILTER NOT EXISTS { ?paper dblp:yearOfEvent ?event } }
  OPTIONAL { ?paper dblp:primaryDocumentPage ?doc }
  OPTIONAL { ?paper dblp:hasSignature ?sig .
             ?sig dblp:signatureOrdinal ?ord ;
                  dblp:signatureDblpName ?name . }
}"#
        );
        assert!(!q.contains("dblp:publishedAsPartOf"));
    }

    #[test]
    fn query_rejects_unsafe_keys() {
        assert!(build_query("sp", 2024).is_ok());
        assert!(build_query("ijcnn-2", 2024).is_ok());
        for bad in ["", "sp> } #", "a b", "sp\"", "../x"] {
            assert!(build_query(bad, 2024).is_err(), "accepted {:?}", bad);
        }
    }

    #[test]
    fn groups_rows_and_orders_authors_by_ordinal() {
        let p = "https://dblp.org/rec/conf/sp/A26";
        let body = response(
            &[
                binding(
                    p,
                    "Paper A.",
                    Some("https://doi.org/10.1/a"),
                    Some((10, "Judy")),
                ),
                binding(
                    p,
                    "Paper A.",
                    Some("https://doi.org/10.1/a"),
                    Some((2, "Bob 0002")),
                ),
                binding(
                    p,
                    "Paper A.",
                    Some("https://doi.org/10.1/a"),
                    Some((1, "Alice")),
                ),
            ],
            Some(3),
        );
        let papers = parse_response(&body, "sp", 2026).unwrap();
        assert_eq!(papers.len(), 1);
        let a = &papers[0];
        assert_eq!(a.title, "Paper A");
        assert_eq!(a.id, compute_id("Paper A"));
        // 数値として並べる（"10" が "2" より前に来ない）
        assert_eq!(a.authors, vec!["Alice", "Bob 0002", "Judy"]);
        assert_eq!(a.url, "https://doi.org/10.1/a");
        assert_eq!(a.conference, "sp");
        assert_eq!(a.year, 2026);
        assert_eq!(a.hash, compute_hash("Paper A", ""));
    }

    #[test]
    fn url_prefers_smallest_document_page_then_record() {
        let body = response(
            &[
                binding(
                    "https://dblp.org/rec/conf/sp/B26",
                    "Paper B",
                    Some("https://z.example/b"),
                    None,
                ),
                binding(
                    "https://dblp.org/rec/conf/sp/B26",
                    "Paper B",
                    Some("https://doi.org/10.1/b"),
                    None,
                ),
                binding("https://dblp.org/rec/conf/sp/C26", "Paper C", None, None),
            ],
            None,
        );
        let papers = parse_response(&body, "sp", 2026).unwrap();
        assert_eq!(papers.len(), 2);
        assert_eq!(papers[0].url, "https://doi.org/10.1/b");
        assert!(papers[0].authors.is_empty());
        assert_eq!(papers[1].url, "https://dblp.org/rec/conf/sp/C26");
    }

    #[test]
    fn usenix_record_without_document_keeps_conference_and_record_url() {
        let record = "https://dblp.org/rec/conf/uss/SmallMMPS08";
        let body = response(
            &[binding(record, "To Catch a Predator.", None, None)],
            Some(1),
        );
        let papers = parse_response(&body, "usenix-security", 2008).unwrap();

        assert_eq!(papers.len(), 1);
        assert_eq!(papers[0].conference, "usenix-security");
        assert_eq!(papers[0].url, record);
        assert_eq!(papers[0].r#abstract, "");
    }

    #[test]
    fn skips_empty_titles_and_accepts_empty_results() {
        let body = response(
            &[binding(
                "https://dblp.org/rec/conf/sp/D26",
                " . ",
                None,
                None,
            )],
            None,
        );
        assert!(parse_response(&body, "sp", 2026).unwrap().is_empty());
        assert!(
            parse_response(&response(&[], Some(0)), "sp", 2026)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn truncated_results_are_an_error() {
        let body = response(
            &[binding("https://dblp.org/rec/conf/sp/E26", "E", None, None)],
            Some(5),
        );
        let err = parse_response(&body, "sp", 2026).unwrap_err().to_string();
        assert!(err.contains("truncated"), "{}", err);
    }

    #[test]
    fn non_json_is_an_error() {
        assert!(parse_response("<html></html>", "sp", 2026).is_err());
    }

    #[tokio::test]
    async fn fetch_sends_query_and_parses() {
        use wiremock::matchers::{method, path, query_param_contains};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let body = response(
            &[binding(
                "https://dblp.org/rec/conf/kdd/F26",
                "Paper F.",
                Some("https://doi.org/10.1/f"),
                Some((1, "Frank")),
            )],
            Some(1),
        );
        Mock::given(method("GET"))
            .and(path("/sparql"))
            .and(query_param_contains(
                "query",
                "<https://dblp.org/streams/conf/kdd>",
            ))
            .and(query_param_contains("query", r#""2026"^^xsd:gYear"#))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;

        let client = reqwest::Client::new();
        let endpoint = format!("{}/sparql", server.uri());
        let papers = fetch_papers_for_year(&client, &endpoint, "kdd", "kdd", 2026, Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(papers.len(), 1);
        assert_eq!(papers[0].title, "Paper F");
        assert_eq!(papers[0].authors, vec!["Frank"]);
    }

    /// FSE 2025 のクエリ（b0bd8c0 の `pacmse_articles: true` で組んだもの）
    const FSE_2025_QUERY: &str = r#"PREFIX dblp: <https://dblp.org/rdf/schema#>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
SELECT ?paper ?title ?doc ?ord ?name WHERE {
  ?paper dblp:publishedInStream <https://dblp.org/streams/conf/sigsoft> ;
         dblp:title ?title .
  {
    VALUES ?vol {
      <https://dblp.org/rec/conf/sigsoft/2025>
      <https://dblp.org/rec/conf/sigsoft/2025-1>
      <https://dblp.org/rec/conf/sigsoft/2025-2>
      <https://dblp.org/rec/conf/sigsoft/2025-3>
      <https://dblp.org/rec/conf/sigsoft/2025-4>
      <https://dblp.org/rec/conf/esec/2025>
      <https://dblp.org/rec/conf/esec/2025-1>
      <https://dblp.org/rec/conf/esec/2025-2>
      <https://dblp.org/rec/conf/esec/2025-3>
      <https://dblp.org/rec/conf/esec/2025-4>
    }
    ?paper a dblp:Inproceedings ;
           dblp:publishedAsPartOf ?vol .
  }
  UNION
  {
    ?paper a dblp:Article ;
           dblp:publishedInStream <https://dblp.org/streams/journals/pacmse> .
  }
  { ?paper dblp:yearOfEvent "2025"^^xsd:gYear }
  UNION
  { ?paper dblp:yearOfPublication "2025"^^xsd:gYear .
     FILTER NOT EXISTS { ?paper dblp:yearOfEvent ?event } }
  OPTIONAL { ?paper dblp:primaryDocumentPage ?doc }
  OPTIONAL { ?paper dblp:hasSignature ?sig .
             ?sig dblp:signatureOrdinal ?ord ;
                  dblp:signatureDblpName ?name . }
}"#;

    #[test]
    fn fse_query_is_unchanged_by_journal_generalisation() {
        // 論文誌を一般化しても，FSE (sigsoft + esec + PACMSE) のクエリは 1 字も変わらない
        let filter = MainProceedingsFilter {
            proceedings_keys: vec!["sigsoft".to_string(), "esec".to_string()],
            journal_articles: vec!["pacmse".to_string()],
            ..Default::default()
        };
        let q = build_main_proceedings_query_with("sigsoft", 2025, &filter).unwrap();
        assert_eq!(q, FSE_2025_QUERY);
        // ISSTA (issta + PACMSE) も，FSE のクエリのキーを置き換えたものと一致する
        let filter = MainProceedingsFilter {
            journal_articles: vec!["pacmse".to_string()],
            ..Default::default()
        };
        let q = build_main_proceedings_query_with("issta", 2025, &filter).unwrap();
        let expected = FSE_2025_QUERY
            .lines()
            .filter(|l| !l.contains("conf/esec/"))
            .collect::<Vec<_>>()
            .join("\n")
            .replace("conf/sigsoft", "conf/issta");
        assert_eq!(q, expected);
    }

    fn cscw_filter() -> MainProceedingsFilter {
        MainProceedingsFilter {
            journal_articles: vec!["pacmhci".to_string()],
            ..Default::default()
        }
    }

    #[test]
    fn cscw_2020_query_unions_pacmhci_articles() {
        let q = build_main_proceedings_query_with("cscw", 2020, &cscw_filter()).unwrap();
        // 論文誌の分岐も会議の stream (conf/cscw) を共有するので，PACM HCI の別会議の号は入らない
        assert!(
            q.contains("?paper dblp:publishedInStream <https://dblp.org/streams/conf/cscw> ;"),
            "{}",
            q
        );
        let article = q
            .split("UNION")
            .find(|part| part.contains("dblp:Article"))
            .expect("no Article branch");
        assert!(
            article.contains("dblp:publishedInStream <https://dblp.org/streams/journals/pacmhci>"),
            "{}",
            q
        );
        assert!(!article.contains("publishedAsPartOf"), "{}", q);
        assert!(!q.contains("journals/pacmse"), "{}", q);
        // 年は出版年でも引く (PACM HCI の論文には開催年が無い)
        assert!(
            q.contains(r#"dblp:yearOfPublication "2020"^^xsd:gYear"#),
            "{}",
            q
        );
        // companion (`2020c`) は本会議録の巻に入れない
        assert_eq!(volumes(&q).len(), 5, "{}", q);
        assert!(!q.contains("2020c>"), "{}", q);
    }

    #[test]
    fn cscw_2015_query_still_lists_main_proceedings_volume() {
        let q = build_main_proceedings_query_with("cscw", 2015, &cscw_filter()).unwrap();
        assert_eq!(volumes(&q)[0], "<https://dblp.org/rec/conf/cscw/2015>", "{}", q);
        assert!(
            q.contains("?paper a dblp:Inproceedings ;\n           dblp:publishedAsPartOf ?vol ."),
            "{}",
            q
        );
        assert!(!q.contains("2015c>"), "{}", q);
    }

    #[test]
    fn several_journals_each_get_an_article_branch() {
        let filter = MainProceedingsFilter {
            journal_articles: vec![
                "pacmse".to_string(),
                "pacmhci".to_string(),
                "pacmse".to_string(),
            ],
            ..Default::default()
        };
        let q = build_main_proceedings_query_with("cscw", 2020, &filter).unwrap();
        assert_eq!(q.matches("dblp:Article").count(), 2, "{}", q);
        assert_eq!(q.matches("journals/pacmse>").count(), 1, "{}", q);
        assert_eq!(q.matches("journals/pacmhci>").count(), 1, "{}", q);
    }

    #[test]
    fn main_proceedings_query_rejects_unsafe_journal_keys() {
        for bad in ["", "pacmhci> } #", "a b", "pacm\"", "../x"] {
            let filter = MainProceedingsFilter {
                journal_articles: vec![bad.to_string()],
                ..Default::default()
            };
            assert!(
                build_main_proceedings_query_with("cscw", 2020, &filter).is_err(),
                "accepted journal key {:?}",
                bad
            );
        }
        let ok = MainProceedingsFilter {
            journal_articles: vec!["pacm_hci-2".to_string()],
            ..Default::default()
        };
        assert!(build_main_proceedings_query_with("cscw", 2020, &ok).is_ok());
    }
}
