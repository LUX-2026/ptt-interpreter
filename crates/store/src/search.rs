//! 搜索查询扩展（契约见 `spec/ipc/08-history-listen-events.md` 的 `search_history`）：
//! 把查询按空格分出的每个词，与「当前启用术语表」的词条及「常被听成」形式互相做**完全相等**
//! （大小写不敏感）的等价扩展。组内是同一词的不同写法（OR），组间仍全部命中（AND）。
//!
//! 边界：只扩查询，不改 FTS 表结构/触发器/排序；不做子串、拼音、编辑距离或语义扩展；
//! 不改词条、不写库。禁用（整表或逐词）不参与扩展；方向不参与筛选（历史可同时含两条链路）。
//! 查询词与扩展形式都含文本，调用方不得记日志。

use crate::model::GlossaryTable;

/// 每个查询词的等价组最多并入的扩展形式数（不含查询词本身）。
/// 512 远大于真实词表里一条词条的 `misheard` 数量，同时把单组参数放大压住。
pub(crate) const MAX_FORMS_PER_GROUP: usize = 512;

/// 整条查询最多并入的扩展形式总数（不含各查询词本身）。
/// 与 [`MAX_FORMS_PER_GROUP`] 一起给出确定的参数上界：极端词表下超出预算的组只保留查询词本身。
pub(crate) const MAX_FORMS_PER_QUERY: usize = 2048;

/// 占位符预算（推导见下，测试 `worst_case_placeholders_stay_far_below_sqlite_limit` 守护）：
/// - 服务层 `history_svc::MAX_QUERY_CHARS = 100` 在进 store 前截断查询；按空格分词后最多 100 个词
///   （保守取值，实际每个分隔符也占一个字，单字词最多 50 个）。
/// - utterance 检索每个形式最多 3 个占位符（1–2 字：raw / translated / 旧译文别名三个 LIKE；
///   ≥3 字：FTS MATCH + 别名 LIKE 两个），总结检索每个形式 1 个。
/// - 最坏：3 × (100 + [`MAX_FORMS_PER_QUERY`]) = 6444，低于 SQLite 默认
///   `SQLITE_MAX_VARIABLE_NUMBER = 32766` 的四分之一；总结侧只有 100 + 2048 = 2148。
///
/// 因此即使词表被灌入上万形式，两条查询也不会触发 “too many SQL variables”。
///
/// 取舍（任务书）：有界扩展会少命中尾部形式，这是健壮性优先；保留顺序固定为
/// 「查询词本身 → 词条在库内的顺序 → 词条内 `word` 与 `misheard` 的顺序」。
///
/// 把查询扩展为等价组：外层每项是一个查询词的候选形式（去重、查询词本身在前），
/// 空查询返回空。同一词条命中时把它的 `word` 与非空 `misheard` 按序并入（兄弟形式等价），
/// 每组最多 [`MAX_FORMS_PER_GROUP`] 个、整条查询最多 [`MAX_FORMS_PER_QUERY`] 个扩展形式。
///
/// 触发条件是**完全相等**（`Unicode` 小写后比较），不是子串：避免「松」这类 1–2 字误听形式
/// 把任何包含它的查询扩成大片无关命中（Cicada 用子串包含，本项目按现有分词口径收窄，见对比依据）。
pub(crate) fn expand_search_terms(query: &str, tables: &[GlossaryTable]) -> Vec<Vec<String>> {
    let tokens: Vec<&str> = query.split_whitespace().collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    let entries: Vec<Vec<String>> = tables
        .iter()
        .filter(|t| t.enabled)
        .flat_map(|t| t.words.iter())
        .filter(|w| w.enabled)
        .map(|w| {
            let mut forms = Vec::with_capacity(1 + w.misheard.len());
            for f in std::iter::once(&w.word).chain(w.misheard.iter()) {
                let f = f.trim();
                if !f.is_empty() {
                    forms.push(f.to_string());
                }
            }
            forms
        })
        .filter(|forms| !forms.is_empty())
        .collect();
    let mut budget = MAX_FORMS_PER_QUERY;
    tokens
        .into_iter()
        .map(|token| {
            let key = token.to_lowercase();
            let mut group = vec![token.to_string()];
            let mut seen = vec![key.clone()];
            let mut added = 0usize;
            'expand: for forms in &entries {
                if !forms.iter().any(|f| f.to_lowercase() == key) {
                    continue;
                }
                for form in forms {
                    let form_key = form.to_lowercase();
                    if seen.contains(&form_key) {
                        continue;
                    }
                    // 组容量或整条查询的预算用完：保序丢弃后面的形式。
                    if added >= MAX_FORMS_PER_GROUP || budget == 0 {
                        break 'expand;
                    }
                    seen.push(form_key);
                    group.push(form.clone());
                    added += 1;
                    budget -= 1;
                }
            }
            group
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{GlossaryDirection, GlossaryWord};

    fn word(word: &str, misheard: &[&str], enabled: bool) -> GlossaryWord {
        GlossaryWord {
            word: word.into(),
            target: String::new(),
            misheard: misheard.iter().map(|s| (*s).to_string()).collect(),
            enabled,
        }
    }

    fn table(enabled: bool, words: Vec<GlossaryWord>) -> GlossaryTable {
        GlossaryTable {
            id: "g1".into(),
            name: "测试".into(),
            direction: GlossaryDirection::Both,
            enabled,
            words,
        }
    }

    #[test]
    fn empty_query_has_no_groups() {
        assert!(expand_search_terms("   ", &[]).is_empty());
    }

    #[test]
    fn no_glossary_keeps_each_token_alone() {
        let groups = expand_search_terms(" budget  评审 ", &[]);
        assert_eq!(
            groups,
            vec![vec!["budget".to_string()], vec!["评审".to_string()]]
        );
    }

    #[test]
    fn both_directions_and_sibling_forms_join_the_same_group() {
        let t = table(true, vec![word("李雷", &["李磊", "李蕾"], true)]);
        let got = |q: &str| expand_search_terms(q, std::slice::from_ref(&t));
        assert_eq!(
            got("李雷"),
            vec![vec![
                "李雷".to_string(),
                "李磊".to_string(),
                "李蕾".to_string()
            ]]
        );
        assert_eq!(
            got("李磊"),
            vec![vec![
                "李磊".to_string(),
                "李雷".to_string(),
                "李蕾".to_string()
            ]]
        );
        assert_eq!(
            got("李蕾"),
            vec![vec![
                "李蕾".to_string(),
                "李雷".to_string(),
                "李磊".to_string()
            ]]
        );
    }

    #[test]
    fn matching_is_case_insensitive_but_not_substring() {
        let t = table(true, vec![word("Zephyr", &["Zefir"], true)]);
        // 词条里的 "Zephyr" 与查询小写同形，不重复加入；形式本身大小写不敏感匹配。
        let groups = expand_search_terms("zephyr", std::slice::from_ref(&t));
        assert_eq!(
            groups,
            vec![vec!["zephyr".to_string(), "Zefir".to_string()]]
        );
        // 子串不触发：与 Cicada 的子串包含规则刻意不同（见模块注释）。
        assert_eq!(
            expand_search_terms("ephy", std::slice::from_ref(&t)),
            vec![vec!["ephy".to_string()]]
        );
    }

    #[test]
    fn disabled_table_or_word_is_ignored() {
        let off_table = table(false, vec![word("李雷", &["李磊"], true)]);
        assert_eq!(
            expand_search_terms("李磊", std::slice::from_ref(&off_table)),
            vec![vec!["李磊".to_string()]]
        );
        let off_word = table(true, vec![word("李雷", &["李磊"], false)]);
        assert_eq!(
            expand_search_terms("李磊", std::slice::from_ref(&off_word)),
            vec![vec!["李磊".to_string()]]
        );
    }

    #[test]
    fn multiple_entries_matching_a_token_merge_without_duplicates() {
        let t = table(
            true,
            vec![
                word("李雷", &["李磊"], true),
                word("李磊年", &["李磊"], true),
            ],
        );
        let groups = expand_search_terms("李磊", std::slice::from_ref(&t));
        assert_eq!(
            groups,
            vec![vec![
                "李磊".to_string(),
                "李雷".to_string(),
                "李磊年".to_string()
            ]]
        );
    }

    #[test]
    fn blank_forms_are_dropped() {
        let t = table(true, vec![word("李雷", &["  ", "李磊"], true)]);
        assert_eq!(
            expand_search_terms("李雷", std::slice::from_ref(&t)),
            vec![vec!["李雷".to_string(), "李磊".to_string()]]
        );
    }

    #[test]
    fn equivalence_group_keeps_query_term_then_first_n_forms() {
        let forms: Vec<String> = (0..MAX_FORMS_PER_GROUP + 5)
            .map(|i| format!("形{i}"))
            .collect();
        let refs: Vec<&str> = forms.iter().map(String::as_str).collect();
        let t = table(true, vec![word("问", &refs, true)]);
        let groups = expand_search_terms("问", std::slice::from_ref(&t));
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        assert_eq!(g.len(), 1 + MAX_FORMS_PER_GROUP);
        assert_eq!(g[0], "问");
        assert_eq!(g[1], "形0");
        assert_eq!(
            g[MAX_FORMS_PER_GROUP],
            format!("形{}", MAX_FORMS_PER_GROUP - 1)
        );
        let first_dropped = format!("形{}", MAX_FORMS_PER_GROUP);
        assert!(!g.iter().any(|f| f == &first_dropped));
    }

    #[test]
    fn query_wide_budget_keeps_groups_in_order() {
        let words: Vec<GlossaryWord> = (0..5)
            .map(|k| {
                let forms: Vec<String> = (0..MAX_FORMS_PER_GROUP)
                    .map(|i| format!("w{k}f{i}"))
                    .collect();
                let refs: Vec<&str> = forms.iter().map(String::as_str).collect();
                word(&format!("t{k}"), &refs, true)
            })
            .collect();
        let t = table(true, words);
        let groups = expand_search_terms("t0 t1 t2 t3 t4", std::slice::from_ref(&t));
        assert_eq!(groups.len(), 5);
        for g in groups.iter().take(4) {
            assert_eq!(g.len(), 1 + MAX_FORMS_PER_GROUP);
        }
        // 预算 2048 = 4 × 512：第 5 组保序丢光扩展形式，只留查询词本身。
        assert_eq!(groups[4], vec!["t4".to_string()]);
        let extra: usize = groups.iter().map(|g| g.len() - 1).sum();
        assert_eq!(extra, MAX_FORMS_PER_QUERY);
    }

    #[test]
    fn worst_case_placeholders_stay_far_below_sqlite_limit() {
        // 服务层 `history_svc::MAX_QUERY_CHARS = 100` 先截断查询；保守按 100 个词算。
        const MAX_QUERY_TOKENS: usize = 100;
        let worst = 3 * (MAX_QUERY_TOKENS + MAX_FORMS_PER_QUERY);
        assert_eq!(worst, 6444);
        assert!(
            worst < 32766 / 4,
            "最坏占位符 {worst} 应远低于 SQLite 默认 32766"
        );
    }
}
