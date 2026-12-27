use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// タイトルからIDを計算（SHA256）
pub fn compute_id(title: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(title.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// 論文を一意に指す URL なら，重複照合用のキーを返す．
///
/// DOI は従来どおり URL 全体を小文字にする．OpenReview は forum の ID だけを使い，
/// ID の大文字小文字は保持する．会議頁など，複数の論文が共有し得る URL は対象外．
pub(crate) fn publication_url_key(url: &str) -> Option<String> {
    const OPENREVIEW_PREFIX: &str = "https://openreview.net/forum?id=";

    let url = url.trim();
    if let Some(query) = url.strip_prefix(OPENREVIEW_PREFIX) {
        let id = query.split('&').next().unwrap_or_default();
        return (!id.is_empty()).then(|| format!("openreview:{id}"));
    }

    let key = url.to_lowercase();
    key.starts_with("https://doi.org/").then_some(key)
}

/// 論文リストページから取得する中間データ（会議非依存）
#[derive(Debug, Clone)]
pub struct PaperListEntry {
    pub title: String,
    pub authors: Vec<String>,
    pub detail_url: String,
    pub track: Option<String>,
}

/// 完全な論文メタ情報（DB保存 + フィルタ入力 + JSON出力で共用）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Paper {
    pub id: String,
    pub conference: String,
    pub year: u16,
    pub title: String,
    pub authors: Vec<String>,
    pub r#abstract: String,
    pub url: String,
    pub pdf_url: Option<String>,
    pub categories: Vec<String>,
    pub hash: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_url_key_keeps_openreview_id_case_and_ignores_later_parameters() {
        let plain = publication_url_key("https://openreview.net/forum?id=AbC_123");
        let with_note =
            publication_url_key("https://openreview.net/forum?id=AbC_123&noteId=reply-1");
        let different_case = publication_url_key("https://openreview.net/forum?id=abc_123");

        assert_eq!(plain, with_note);
        assert_ne!(plain, different_case);
    }

    #[test]
    fn publication_url_key_rejects_empty_openreview_id_and_unrelated_urls() {
        assert_eq!(
            publication_url_key("https://openreview.net/forum?id="),
            None
        );
        assert_eq!(
            publication_url_key("https://openreview.net/group?id=AbC_123"),
            None
        );
        assert_eq!(publication_url_key("https://example.com/program"), None);
    }

    #[test]
    fn publication_url_key_preserves_doi_case_insensitive_matching() {
        assert_eq!(
            publication_url_key(" HTTPS://DOI.ORG/10.1177/AbC "),
            Some("https://doi.org/10.1177/abc".to_string())
        );
    }
}
