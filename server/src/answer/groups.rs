//! 意味の似た「答えられなかった質問」をまとめる計算（09-qa-chatbot.md「似た質問のまとめ」、M5）。
//!
//! - まとまりどうしの平均のコサイン類似度（平均連結法）で、近いものから順に、基準を下回るまでまとめる。1つでも近ければ
//!   つなぐ方法は、別の話題が鎖のようにつながるので使わない。
//! - まとめるのは、同じロケールで、埋め込みのある質問だけ。ほかの質問は1つだけのまとまりにする。
//! - 計算の量は、質問の数の2乗から3乗に比例する。呼ぶ側が数を [`MAX_QUESTIONS`] までに絞り、非同期の処理を止めないよう
//!   別のスレッドで動かす。上限の1000件で、1024次元なら約1秒、2000次元なら約2秒（2026-12-23、手元の計測）。

use std::collections::BTreeMap;

use tokio::sync::Semaphore;

/// まとめる対象にする質問（同じ文は1つに数える）の数の上限。
pub const MAX_QUESTIONS: usize = 1000;

/// まとめる計算を同時に動かす数（件数が多いと、1回に1〜2秒とメモリを使うため）。DBから読む前に取り、計算が終わるまで持つ。
pub static SLOTS: Semaphore = Semaphore::const_new(2);

/// まとめる質問。`embedding` は、比べられる（同じモデルで作った）埋め込みがなければ None。
pub struct Question<'a> {
    pub locale: &'a str,
    pub embedding: Option<&'a [f32]>,
}

/// 質問をまとめる。返すのは、`questions` の番号のまとまり（それぞれの中は番号の順、まとまりは先頭の番号の順）。
/// `similarity` が None なら、どれもまとめない。
pub fn group(questions: &[Question<'_>], similarity: Option<f64>) -> Vec<Vec<usize>> {
    let mut groups = Vec::new();
    let mut by_locale: BTreeMap<&str, Vec<(usize, Vec<f32>)>> = BTreeMap::new();
    for (i, q) in questions.iter().enumerate() {
        match q.embedding.filter(|_| similarity.is_some()).and_then(unit) {
            Some(v) => by_locale.entry(q.locale).or_default().push((i, v)),
            None => groups.push(vec![i]),
        }
    }
    if let Some(similarity) = similarity {
        for comparable in by_locale.values() {
            groups.extend(average_linkage(comparable, similarity));
        }
    }
    groups.sort_unstable_by_key(|g| g[0]);
    groups
}

/// 長さを1にする（長さが0・有限でなければ None）。
fn unit(v: &[f32]) -> Option<Vec<f32>> {
    let norm = dot(v, v).sqrt();
    (norm.is_finite() && norm > 0.0).then(|| v.iter().map(|x| x / norm).collect())
}

/// 内積。
fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// 平均連結法。`items` は番号の順に並んだ、長さが1の埋め込み。
fn average_linkage(items: &[(usize, Vec<f32>)], similarity: f64) -> Vec<Vec<usize>> {
    let n = items.len();
    // まとまりどうしの平均の類似度（対称）
    let mut near = vec![0.0_f64; n * n];
    for i in 0..n {
        for j in 0..i {
            let s = f64::from(dot(&items[i].1, &items[j].1));
            near[i * n + j] = s;
            near[j * n + i] = s;
        }
    }
    let mut groups: Vec<Vec<usize>> = items.iter().map(|(i, _)| vec![*i]).collect();
    // 残っているまとまり（まとめたら、番号の大きいほうを外す）
    let mut active: Vec<usize> = (0..n).collect();
    while let Some((a, b)) = nearest(&near, n, &active, similarity) {
        let (size_a, size_b) = (count(&groups[a]), count(&groups[b]));
        for &c in active.iter().filter(|&&c| c != a && c != b) {
            let s = (near[a * n + c] * size_a + near[b * n + c] * size_b) / (size_a + size_b);
            near[a * n + c] = s;
            near[c * n + a] = s;
        }
        let moved = std::mem::take(&mut groups[b]);
        groups[a].extend(moved);
        active.retain(|&c| c != b);
    }
    groups.retain(|g| !g.is_empty());
    for g in &mut groups {
        g.sort_unstable();
    }
    groups
}

/// 基準以上で、いちばん近い2つのまとまり（番号の小さいほうが先）。同じ近さなら、先に見つけたもの。
fn nearest(near: &[f64], n: usize, active: &[usize], similarity: f64) -> Option<(usize, usize)> {
    let mut best = None;
    let mut best_similarity = similarity;
    for (at, &a) in active.iter().enumerate() {
        let row = &near[a * n..(a + 1) * n];
        for &b in &active[at + 1..] {
            if row[b] > best_similarity || (best.is_none() && row[b] >= similarity) {
                best = Some((a, b));
                best_similarity = row[b];
            }
        }
    }
    best
}

/// まとまりの中の質問の数（重みに使う）。
fn count(group: &[usize]) -> f64 {
    f64::from(u32::try_from(group.len()).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 平面の上の、角度（度）だけ傾いた向き。2つの類似度は、角度の差の余弦になる。
    fn at(degrees: f32) -> Vec<f32> {
        let r = degrees.to_radians();
        // 長さは結果に影響しない
        vec![3.0 * r.cos(), 3.0 * r.sin()]
    }

    fn grouped(items: &[(&str, Option<Vec<f32>>)], similarity: Option<f64>) -> Vec<Vec<usize>> {
        let questions: Vec<Question<'_>> = items
            .iter()
            .map(|(locale, v)| Question {
                locale,
                embedding: v.as_deref(),
            })
            .collect();
        group(&questions, similarity)
    }

    #[test]
    fn close_questions_are_grouped_and_far_ones_are_not() {
        let items = [
            ("ja", Some(at(0.0))),
            ("ja", Some(at(90.0))),
            ("ja", Some(at(10.0))),
            ("ja", Some(at(95.0))),
        ];
        assert_eq!(grouped(&items, Some(0.7)), [vec![0, 2], vec![1, 3]]);
        // 「まとめない」
        assert_eq!(grouped(&items, None), [[0], [1], [2], [3]]);
    }

    #[test]
    fn a_chain_of_close_questions_does_not_become_one_group() {
        // 隣どうしは cos 41° ≒ 0.75 以上で基準より近いが、端どうしは遠い
        let items: Vec<_> = [0.0, 39.0, 80.0, 119.0].map(|d| ("ja", Some(at(d)))).into();
        assert_eq!(grouped(&items, Some(0.7)), [vec![0, 1], vec![2, 3]]);
    }

    #[test]
    fn the_average_counts_every_question_equally() {
        // 0・2・4度がまとまった後、54度との平均は (cos 54 + cos 52 + cos 50) / 3 ≒ 0.6154
        let items: Vec<_> = [0.0, 2.0, 4.0, 54.0].map(|d| ("ja", Some(at(d)))).into();
        assert_eq!(grouped(&items, Some(0.615)), [[0, 1, 2, 3]]);
        assert_eq!(grouped(&items, Some(0.616)), [vec![0, 1, 2], vec![3]]);
    }

    #[test]
    fn only_comparable_questions_in_the_same_locale_are_grouped() {
        let items = [
            ("ja", Some(at(0.0))),
            ("en", Some(at(0.0))),
            ("ja", None),
            ("ja", Some(at(1.0))),
            ("ja", Some(vec![0.0, 0.0])),
        ];
        assert_eq!(
            grouped(&items, Some(0.7)),
            [vec![0, 3], vec![1], vec![2], vec![4]]
        );
    }

    /// 上限の数での速さを測る（`--ignored --nocapture --release` で動かす。合否は見ない）。
    #[test]
    #[ignore = "a measurement, not a check"]
    fn measure_the_largest_input() {
        for dimensions in [1024, 2000] {
            // 線形合同法の擬似乱数。50個の話題のまわりに散らす
            let mut seed = 1_u32;
            let mut next = || {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                f32::from(u16::try_from(seed >> 16).unwrap_or(0)) / 32_768.0 - 1.0
            };
            let topics: Vec<Vec<f32>> = (0..50)
                .map(|_| (0..dimensions).map(|_| next()).collect())
                .collect();
            let vectors: Vec<Vec<f32>> = (0..MAX_QUESTIONS)
                .map(|i| topics[i % 50].iter().map(|x| x + 0.5 * next()).collect())
                .collect();
            let questions: Vec<Question<'_>> = vectors
                .iter()
                .map(|v| Question {
                    locale: "ja",
                    embedding: Some(v),
                })
                .collect();
            let started = std::time::Instant::now();
            let groups = group(&questions, Some(0.7)).len();
            println!(
                "{dimensions} dimensions: {groups} groups in {:?}",
                started.elapsed()
            );
        }
    }
}
