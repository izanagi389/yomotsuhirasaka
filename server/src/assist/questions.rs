//! 編集者向けのAI支援に渡す、答えられなかった質問（09-qa-chatbot.md「似た質問のまとめ」の「AI支援」、M5）。
//!
//! - 質問ログの画面と同じ計算でまとめる（[`log::Stored::into_groups`]）。「書くべき記事の構成案」には、まとまりの質問を
//!   多い順に渡し、「構成の確認」には、各まとまりの見出しの質問を渡す。
//! - 渡すたびに質問ログを読み直す。質問を保存した後に、「拒否する語」やマスクの決まりが増えていることがあるので、
//!   拒否する語に当てはまる質問は渡さず、渡す文はもう一度マスクする（INV-QA-15, 16。`answer::reembed` と同じ）。
//! - まとめる計算には1〜2秒かかることがある。その間に消した質問を送らないよう、送る直前に [`confirm`] で照合し直す。
//! - 対象は、画面と同じく、件数の多い順に [`MAX_QUESTIONS`](crate::answer::groups::MAX_QUESTIONS) 種類まで（ロケールでは分けない）。

use std::collections::HashMap;

use anyhow::Result;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::answer::log::Group;
use crate::answer::refuse;
use crate::answer::{group_slots, reembed, settings};
use crate::http::AppState;
use crate::workspace_db::WorkspaceDb;

/// 構成案で LLM に渡す質問の数の上限。
const OUTLINE_QUESTIONS: usize = 10;

/// LLM に渡す質問。`text` は、マスクし直した文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub key: String,
    pub text: String,
}

/// 構成案の元にする質問と、そのロケール。
pub struct OutlineSource {
    pub locale: String,
    /// 選んだ質問が先頭で、残りは件数の多い順。拒否する語に当てはまる質問は（選んだ質問でも）除いてある。空のこともある。
    pub questions: Vec<Question>,
}

/// `key` の質問があるまとまりの質問（[`OUTLINE_QUESTIONS`] 件まで）。質問がもうなければ None。
pub async fn for_outline(
    state: &AppState,
    db: &WorkspaceDb,
    ws: Uuid,
    key: &str,
) -> Result<Option<OutlineSource>> {
    let (groups, refusal) = current(state, db, ws).await?;
    Ok(outline_source(groups, &refusal, key))
}

/// 各まとまりの見出しの質問（`locale` の、件数の多いまとまりから `max` 件まで）。
pub async fn headings(
    state: &AppState,
    db: &WorkspaceDb,
    ws: Uuid,
    locale: &str,
    max: usize,
) -> Result<Vec<Question>> {
    let (groups, refusal) = current(state, db, ws).await?;
    Ok(heading_questions(groups, &refusal, locale, max))
}

/// 今の質問ログのまとまり（件数の合計の多い順）と、答えない質問の決まり。
async fn current(
    state: &AppState,
    db: &WorkspaceDb,
    ws: Uuid,
) -> Result<(Vec<Group>, refuse::Rules)> {
    let slot = group_slots::SLOTS.acquire(db).await?;
    let (_, stored) = reembed::load(state, db, ws).await?;
    let refusal = stored.refusal.clone();
    let groups = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        stored.into_groups()
    })
    .await?;
    Ok((groups, refusal))
}

/// 選んだ質問のうち、今も残っていて、渡してよいもの（順番はそのまま。文は読み直したもの）。
///
/// 質問の行を共有ロックで読む。同じトランザクションの中で確かめた質問は、確定するまで消えない（消す操作は、確定を待つ）。
pub async fn confirm(conn: &mut PgConnection, questions: Vec<Question>) -> Result<Vec<Question>> {
    let refusal = settings::refusal(conn).await?;
    let keys: Vec<&str> = questions.iter().map(|q| q.key.as_str()).collect();
    // 消す操作は同じ質問の行をすべて消すので、ロックするのは、いちばん新しい行だけでよい
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT q.key, q.question FROM question_log q
         WHERE q.id IN (
           SELECT DISTINCT ON (l.key) l.id FROM question_log l, question_log_settings s
           WHERE l.key = ANY($1) AND s.enabled
             AND l.asked_at > now() - make_interval(days => s.retention_days)
           ORDER BY l.key, l.asked_at DESC)
         FOR SHARE OF q",
    )
    .bind(keys)
    .fetch_all(&mut *conn)
    .await?;
    let mut current: HashMap<String, String> = rows.into_iter().collect();
    Ok(questions
        .into_iter()
        .filter_map(|q| {
            let text = current.remove(&q.key)?;
            sendable(q.key, &text, &refusal)
        })
        .collect())
}

/// 渡してよい質問なら、マスクし直して返す。
fn sendable(key: String, question: &str, refusal: &refuse::Rules) -> Option<Question> {
    (!refusal.refuses(question)).then(|| Question {
        key,
        text: crate::mask::mask(question),
    })
}

fn outline_source(groups: Vec<Group>, refusal: &refuse::Rules, key: &str) -> Option<OutlineSource> {
    let mut candidates = groups
        .into_iter()
        .map(|g| g.candidates)
        .find(|c| c.iter().any(|c| c.id == key))?;
    // 選んだ質問は、件数が少なくても必ず入れる（見出しなら、もともと先頭にある）
    candidates.sort_by_key(|c| c.id != key);
    let locale = candidates.first()?.locale.clone();
    let questions = candidates
        .into_iter()
        .filter_map(|c| sendable(c.id, &c.question, refusal))
        .take(OUTLINE_QUESTIONS)
        .collect();
    Some(OutlineSource { locale, questions })
}

fn heading_questions(
    groups: Vec<Group>,
    refusal: &refuse::Rules,
    locale: &str,
    max: usize,
) -> Vec<Question> {
    groups
        .into_iter()
        .filter_map(|g| g.candidates.into_iter().next())
        .filter(|c| c.locale == locale)
        .filter_map(|c| sendable(c.id, &c.question, refusal))
        .take(max)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::answer::log;

    fn group(locale: &str, questions: &[&str]) -> Group {
        Group {
            count: 1,
            candidates: questions
                .iter()
                .map(|q| log::Candidate {
                    id: format!("key of {q}"),
                    question: (*q).to_owned(),
                    locale: locale.to_owned(),
                    count: 1,
                    last_asked_at: String::new(),
                })
                .collect(),
        }
    }

    fn texts(questions: &[Question]) -> Vec<&str> {
        questions.iter().map(|q| q.text.as_str()).collect()
    }

    fn refusing(word: &str) -> refuse::Rules {
        refuse::Rules {
            words: vec![word.to_owned()],
            ..refuse::Rules::default()
        }
    }

    #[test]
    fn an_outline_uses_the_questions_of_one_group() {
        let many: Vec<String> = (0..12).map(|n| format!("質問{n}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let groups = || vec![group("ja", &["別の話題"]), group("ja", &many)];
        let none = refuse::Rules::default();

        let source = outline_source(groups(), &none, "key of 質問0").unwrap();
        assert_eq!(texts(&source.questions), many[..OUTLINE_QUESTIONS]);
        // 件数の少ない質問を選んでも、その質問は必ず入る
        let source = outline_source(groups(), &none, "key of 質問11").unwrap();
        assert_eq!(texts(&source.questions)[..2], ["質問11", "質問0"]);
        assert_eq!(source.questions.len(), OUTLINE_QUESTIONS);
        assert!(outline_source(groups(), &none, "key of 消えた質問").is_none());
    }

    #[test]
    fn refused_questions_are_left_out_and_the_rest_is_masked_again() {
        let groups = || {
            vec![
                group("ja", &["極秘の計画", "連絡先は a@example.test ですか"]),
                group("en", &["Where is it?"]),
                group("ja", &["連絡先は b@example.test ですか", "見出しではない"]),
            ]
        };
        let refusal = refusing("極秘");
        let source = outline_source(groups(), &refusal, "key of 極秘の計画").unwrap();
        assert_eq!(texts(&source.questions), ["連絡先は [email] ですか"]);
        // 見出しを渡せないまとまりは、ほかの質問で代えずに飛ばす
        let headings = heading_questions(groups(), &refusal, "ja", 30);
        assert_eq!(texts(&headings), ["連絡先は [email] ですか"]);
        assert_eq!(headings[0].key, "key of 連絡先は b@example.test ですか");
        assert_eq!(
            heading_questions(groups(), &refuse::Rules::default(), "ja", 1).len(),
            1
        );
    }
}
