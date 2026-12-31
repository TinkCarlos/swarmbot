//! Dynamic L0-L4 budget prediction, pre-launch spending guards, and generic evidence windowing.
use super::*;
use std::collections::BTreeSet;

pub(super) const DESIGN_L0_HOST: u64 = 0;
pub(super) const DESIGN_L1_LIGHT_QA: u64 = 450;
pub(super) const DESIGN_L2_LIGHT_EDIT: u64 = 1_050;
pub(super) const DESIGN_L4_DUAL_EDIT: u64 = 2_000;
pub(super) const DESIGN_L4_LIGHT_REVIEW: u64 = 1_500;
pub(super) const CLI_FIXED_PREFIX_TOKENS: u64 = 2_450;
pub(super) const CLI_TOOL_ROUND_TOKENS: u64 = 1_800;
pub(super) const RESUME_TOOL_OVERHEAD_TOKENS: u64 = 1_200;

pub(super) const EXACT_SHA_FOCUSED_BYTES: usize = 1_100;
pub(super) const EXACT_SHA_FALLBACK_BYTES: usize = 4_096;
pub(super) const ATTACHMENT_WINDOW_QA_BYTES: usize = 1_500;
pub(super) const ATTACHMENT_WINDOW_REVIEW_BYTES: usize = 900;
pub(super) const REVIEW_FILE_FULL_BYTES: usize = 1_600;
pub(super) const REVIEW_FILE_WINDOW_BYTES: usize = 2_000;
pub(super) const REVIEW_FILE_GENERIC_WINDOW_BYTES: usize = 2_600;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BudgetSummary {
    pub tier: &'static str,
    pub chosen_strategy: &'static str,
    pub design_budget_tokens: u64,
    pub estimated_input_tokens: u64,
    pub estimated_total_tokens: u64,
    pub native_estimated_tokens: u64,
    pub expected_tool_calls: u64,
    pub upgrade_blocked: bool,
}

impl BudgetSummary {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "tier": self.tier,
            "chosenStrategy": self.chosen_strategy,
            "designBudgetTokens": self.design_budget_tokens,
            "estimatedInputTokens": self.estimated_input_tokens,
            "estimatedTotalTokens": self.estimated_total_tokens,
            "nativeEstimatedTokens": self.native_estimated_tokens,
            "expectedToolCalls": self.expected_tool_calls,
            "upgradeBlocked": self.upgrade_blocked,
        })
    }
}

pub(super) fn estimate_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let ascii = text.bytes().filter(|b| b.is_ascii()).count() as u64;
    let non_ascii = (text.len() as u64).saturating_sub(ascii);
    ascii.div_ceil(4).saturating_add(non_ascii.div_ceil(2)).max(1)
}

pub(super) fn estimate_native_vs_resume_cost(
    query_bytes: u64,
    est_tools: u64,
    prior_last_input: Option<u64>,
    hist_avg_tokens: Option<u64>,
) -> (u64, Option<u64>, bool) {
    let est_inc = (query_bytes / 3).max(64);
    let est_cold_model = CLI_FIXED_PREFIX_TOKENS
        .saturating_add(est_inc.saturating_add(900))
        .saturating_add(
            est_tools.saturating_mul(CLI_FIXED_PREFIX_TOKENS.saturating_add(CLI_TOOL_ROUND_TOKENS)),
        );
    let est_cold = hist_avg_tokens
        .filter(|&h| h > 0)
        .map_or(est_cold_model, |h| h.saturating_add(est_cold_model) / 2);
    let est_resume = prior_last_input.filter(|&p| p > 0).map(|last| {
        last.saturating_add(est_inc)
            .saturating_add(est_tools.saturating_mul(last.saturating_add(RESUME_TOOL_OVERHEAD_TOKENS)))
    });
    let should_rotate = est_resume.is_some_and(|r| r > est_cold_model);
    (est_cold, est_resume, should_rotate)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_call_budget(
    level: &'static str,
    strategy: &'static str,
    prompt_text: &str,
    is_review: bool,
    is_open_v5: bool,
    collective: bool,
    hist_avg_tokens: Option<u64>,
    prior_last_input: Option<u64>,
) -> BudgetSummary {
    let est_in = estimate_tokens(prompt_text);
    let expected_tools = match strategy {
        "host" | "preset" | "light" | "controlled" | "direct" => 0,
        "resume" => 2,
        _ => {
            if is_review {
                3
            } else {
                2
            }
        }
    };
    let (native_est, resume_est, _) = estimate_native_vs_resume_cost(
        prompt_text.len() as u64,
        if is_review { 3 } else { 2 },
        prior_last_input,
        hist_avg_tokens,
    );
    let est_out = match strategy {
        "host" | "preset" => 0,
        "controlled" => {
            if is_open_v5 {
                320
            } else {
                240
            }
        }
        "light" => {
            if is_review {
                260
            } else {
                120
            }
        }
        "direct" => 200,
        _ => 420,
    };
    let est_total = match strategy {
        "host" | "preset" => 0,
        "resume" => resume_est.unwrap_or_else(|| est_in.saturating_add(est_out)),
        "native" => native_est,
        _ => est_in.saturating_add(est_out),
    };
    let design_budget = match (level, strategy, collective, is_review) {
        (_, "host" | "preset", _, _) => DESIGN_L0_HOST,
        (_, "controlled", true, _) => DESIGN_L4_DUAL_EDIT,
        (_, "controlled", false, _) => DESIGN_L2_LIGHT_EDIT,
        (_, "light", _, true) => DESIGN_L4_LIGHT_REVIEW,
        (_, "light" | "direct", _, false) => DESIGN_L1_LIGHT_QA,
        _ => native_est,
    };
    let upgrade_blocked = strategy == "controlled" || (strategy == "light" && is_review);
    BudgetSummary {
        tier: if collective { "L4" } else { level },
        chosen_strategy: strategy,
        design_budget_tokens: design_budget,
        estimated_input_tokens: est_in,
        estimated_total_tokens: est_total,
        native_estimated_tokens: native_est,
        expected_tool_calls: expected_tools,
        upgrade_blocked,
    }
}

/// Only stop before dispatch once prior settled work in this turn already spent budget (`used > 0`),
/// preserving receipt-time enforcement for the very first call when `max_total_tokens` is tiny.
pub(super) fn turn_budget_already_exhausted(
    conn: &Connection,
    turn_id: &str,
    max_total_tokens: Option<u64>,
) -> Result<Option<(u64, u64)>> {
    let Some(limit) = max_total_tokens else {
        return Ok(None);
    };
    // Pass Some(u64::MAX) so partial/missing finished rows fail closed instead of being skipped.
    let used = ledger::check_turn_usage(conn, turn_id, None, Some(u64::MAX))?;
    if used > 0 && used >= limit {
        Ok(Some((used, limit)))
    } else {
        Ok(None)
    }
}

pub(super) fn can_afford_second_light_call(
    turn_used_before: u64,
    usage1: &Value,
    second_prompt: &str,
    min_out: u64,
    bot_max: Option<u64>,
    turn_max: Option<u64>,
) -> bool {
    if usage1["partial"] == true {
        return false;
    }
    let Some(u1) = usage1["totalTokens"].as_u64() else {
        return false;
    };
    let est2 = estimate_tokens(second_prompt).saturating_add(min_out);
    bot_max.is_none_or(|m| u1.saturating_add(est2) <= m)
        && turn_max.is_none_or(|m| turn_used_before.saturating_add(u1).saturating_add(est2) <= m)
}

pub(super) fn predicted_job_tier_cost(
    is_read_only: bool,
    is_review: bool,
    has_single_file_write: bool,
    light_v5: bool,
    controlled_v4: bool,
    warm_resume: bool,
    hist_tokens: i64,
) -> i64 {
    if !is_read_only && has_single_file_write && light_v5 && controlled_v4 {
        DESIGN_L2_LIGHT_EDIT as i64
    } else if is_read_only && is_review && light_v5 {
        DESIGN_L4_LIGHT_REVIEW as i64
    } else if is_read_only && light_v5 {
        DESIGN_L1_LIGHT_QA as i64
    } else if warm_resume {
        hist_tokens.max(3_500)
    } else {
        hist_tokens.max(9_000)
    }
}

pub(super) fn is_holistic_attachment_query(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    [
        "总结",
        "概括",
        "全文",
        "目录",
        "所有",
        "全部",
        "完整",
        "通读",
        "逐章",
        "列出所有",
        "summarize",
        "summarise",
        "overview",
        "full text",
        "entire ",
        "table of contents",
        "list all",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

pub(super) fn attachment_window_cap(query: &str, for_review: bool) -> Option<usize> {
    if is_holistic_attachment_query(query) {
        None
    } else {
        Some(if for_review {
            ATTACHMENT_WINDOW_REVIEW_BYTES
        } else {
            ATTACHMENT_WINDOW_QA_BYTES
        })
    }
}

fn line_byte_spans(source: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = 0usize;
    for (idx, b) in source.bytes().enumerate() {
        if b == b'\n' {
            spans.push((start, idx + 1));
            start = idx + 1;
        }
    }
    if start < source.len() {
        spans.push((start, source.len()));
    }
    spans
}

fn anchor_locator_clause(goal: &str) -> &str {
    let lower = goal.to_ascii_lowercase();
    for sep in ["插入文本为", "插入内容为", "替换为", "insert text", "replace with"] {
        if let Some(pos) = lower.find(sep) {
            // Find matching char boundary in original string (safe for ASCII & CJK).
            if let Some(orig_pos) = goal.find(sep) {
                if orig_pos > 0 {
                    return &goal[..orig_pos];
                }
            } else if pos > 0 && goal.is_char_boundary(pos) {
                return &goal[..pos];
            }
        }
    }
    goal
}

fn extract_anchor_candidates(text: &str, lower_path: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for kw in extract_query_keywords(text) {
        if kw.len() >= 4 && !lower_path.contains(&kw) && seen.insert(kw.clone()) {
            out.push(kw);
        }
    }
    // Also retain full multi-token declaration prefixes like `public static func allClear(`.
    let mut run = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '(' | ')' | ':' | '.') {
            run.push(ch);
        } else {
            if run.len() >= 6 && run.contains('(') {
                let low = run.to_ascii_lowercase();
                if !lower_path.contains(&low) && seen.insert(low.clone()) {
                    out.push(low);
                }
            }
            run.clear();
        }
    }
    if run.len() >= 6 && run.contains('(') {
        let low = run.to_ascii_lowercase();
        if !lower_path.contains(&low) && seen.insert(low.clone()) {
            out.push(low);
        }
    }
    out
}

/// IDF/uniqueness-first line-aligned fragment selection for `ExactSha` controlled edits.
/// Falls back to a 4,096-byte window if no unique line anchor fits inside ~1,100 bytes.
pub(super) fn select_exact_sha_fragment<'a>(
    source: &'a str,
    path: &str,
    goal: &str,
) -> Option<&'a str> {
    if source.len() <= EXACT_SHA_FOCUSED_BYTES {
        return Some(source);
    }
    let lower = source.to_ascii_lowercase();
    let lower_path = path.to_ascii_lowercase();
    let locator = anchor_locator_clause(goal);
    let primary_cands = extract_anchor_candidates(locator, &lower_path);
    let fallback_cands = if locator.len() < goal.len() {
        extract_anchor_candidates(goal, &lower_path)
    } else {
        Vec::new()
    };

    let pick_best = |cands: &[String]| -> Option<(usize, usize, usize)> {
        cands
            .iter()
            .filter_map(|w| {
                let cnt = lower.matches(w.as_str()).count();
                if cnt == 0 {
                    return None;
                }
                let pos = lower.find(w.as_str())?;
                Some((cnt, w.len(), pos))
            })
            .max_by(|a, b| {
                (a.0 == 1)
                    .cmp(&(b.0 == 1))
                    .then_with(|| (a.0 <= 3).cmp(&(b.0 <= 3)))
                    .then_with(|| b.0.cmp(&a.0))
                    .then_with(|| a.1.cmp(&b.1))
            })
    };

    let (cnt, _len, pos) = pick_best(&primary_cands).or_else(|| pick_best(&fallback_cands))?;
    if cnt == 1 {
        let spans = line_byte_spans(source);
        if let Some((line_start, line_end)) = spans
            .iter()
            .copied()
            .find(|&(s, e)| s <= pos && pos < e)
        {
            let anchor_line = source[line_start..line_end].trim_end_matches(['\r', '\n']);
            let anchor_trim = anchor_line.trim();
            if !anchor_trim.is_empty() && source.matches(anchor_trim).count() == 1 {
                let want_start = pos.saturating_sub(320);
                let want_end = pos.saturating_add(780).min(source.len());
                let frag_start = spans
                    .iter()
                    .find(|&&(_, e)| e > want_start)
                    .map_or(0, |&(s, _)| s)
                    .min(line_start);
                let frag_end = spans
                    .iter()
                    .rev()
                    .find(|&&(s, _)| s < want_end)
                    .map_or(source.len(), |&(_, e)| e)
                    .max(line_end);
                let fragment = &source[frag_start..frag_end];
                if fragment.len() <= EXACT_SHA_FOCUSED_BYTES + 256
                    && fragment.contains(anchor_line)
                    && source.find(anchor_line) == source.rfind(anchor_line)
                {
                    return Some(fragment);
                }
            }
        }
    }

    let start = source.ceil_char_boundary(pos.saturating_sub(1_536));
    Some(&source[start..floor_str_utf8(source, (start + EXACT_SHA_FALLBACK_BYTES).min(source.len()))])
}

fn parse_unified_diff_hunk_ranges(diff_text: &str, max_lines: usize) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    for line in diff_text.lines() {
        let Some(rest) = line.strip_prefix("@@ ") else {
            continue;
        };
        let Some(plus_part) = rest.split_whitespace().find(|tok| tok.starts_with('+')) else {
            continue;
        };
        let nums = &plus_part[1..];
        let (start_str, len_str) = nums.split_once(',').unwrap_or((nums, "1"));
        let Ok(new_start_1) = start_str.parse::<usize>() else {
            continue;
        };
        let new_len = len_str.parse::<usize>().unwrap_or(1).max(1);
        let idx0 = new_start_1.saturating_sub(1);
        let lo = idx0.saturating_sub(7);
        let hi = idx0.saturating_add(new_len).saturating_add(10).min(max_lines);
        if lo < hi {
            ranges.push((lo, hi));
        }
    }
    ranges
}

fn file_stem_ignore_set(file_stem: &str) -> BTreeSet<String> {
    let mut ignore = BTreeSet::new();
    let stem_low = file_stem.to_ascii_lowercase();
    if !stem_low.is_empty() {
        ignore.insert(stem_low);
    }
    for s in execution::identifier_stems(file_stem) {
        ignore.insert(s);
    }
    ignore
}

fn is_skeleton_decl_line(trimmed: &str) -> bool {
    [
        "public ",
        "pub ",
        "func ",
        "fn ",
        "static func ",
        "enum ",
        "struct ",
        "class ",
        "actor ",
        "extension ",
        "impl ",
        "export ",
    ]
    .iter()
    .any(|p| trimmed.starts_with(p))
}

fn extract_exact_query_idents(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            buf.push(ch);
        } else {
            if buf.len() >= 4 {
                let low = buf.to_ascii_lowercase();
                if !matches!(
                    low.as_str(),
                    "sources" | "tests" | "swift" | "true" | "false" | "public" | "static" | "func"
                ) && !out.contains(&low)
                {
                    out.push(low);
                }
            }
            buf.clear();
        }
    }
    if buf.len() >= 4 {
        let low = buf.to_ascii_lowercase();
        if !out.contains(&low) {
            out.push(low);
        }
    }
    out
}

/// Diff- and symbol-guided review excerpt preserving imports, declaration skeleton,
/// changed hunks, and full bodies of queried symbols within `max_bytes`.
pub(super) fn budget_review_file_excerpt(
    source: &str,
    diff_text: Option<&str>,
    query_and_goal: &str,
    file_path: &str,
    max_bytes: usize,
) -> String {
    if source.len() <= REVIEW_FILE_FULL_BYTES {
        return evidence::numbered_lines(source);
    }
    let lines: Vec<&str> = source.lines().collect();
    let mut keep_header = BTreeSet::new();
    for (i, line) in lines.iter().enumerate().take(12) {
        let t = line.trim();
        if t.starts_with("import ") || t.starts_with("use ") || t.starts_with("package ") {
            keep_header.insert(i);
        }
    }

    let mut diff_lines = Vec::new();
    if let Some(diff) = diff_text {
        for (lo, hi) in parse_unified_diff_hunk_ranges(diff, lines.len()) {
            for idx in lo..hi {
                diff_lines.push(idx);
            }
        }
    }

    let stem = std::path::Path::new(file_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let ignore = file_stem_ignore_set(stem);
    let exact_idents: Vec<String> = extract_exact_query_idents(query_and_goal)
        .into_iter()
        .filter(|tok| !ignore.contains(tok))
        .collect();
    let stems: Vec<String> = execution::identifier_stems(query_and_goal)
        .into_iter()
        .filter(|s| s.len() >= 4 && !ignore.contains(s))
        .collect();

    let mut scored_lines: Vec<(usize, u32)> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let low = line.to_ascii_lowercase();
        let trimmed = line.trim();
        let mut score = 0u32;
        for id in &exact_idents {
            if let Some(pos) = low.find(id.as_str()) {
                let before_ok = pos == 0 || !low.as_bytes()[pos - 1].is_ascii_alphanumeric();
                let after = pos + id.len();
                let after_ok = after == low.len() || !low.as_bytes()[after].is_ascii_alphanumeric();
                let whole = before_ok && after_ok;
                let pts = match (whole, is_skeleton_decl_line(trimmed)) {
                    (true, true) => 16,
                    (true, false) => 10,
                    (false, true) => 6,
                    (false, false) => 3,
                };
                score = score.saturating_add(pts);
            }
        }
        if score == 0 {
            for st in &stems {
                if low.contains(st.as_str()) && is_skeleton_decl_line(trimmed) {
                    score = score.saturating_add(4);
                }
            }
        }
        if score > 0 {
            scored_lines.push((idx, score));
        }
    }
    // Fill priority order: header -> diff hunks -> highest-scoring symbol windows -> skeleton.
    scored_lines.sort_by_key(|a| std::cmp::Reverse((a.1, std::cmp::Reverse(a.0))));
    let mut symbol_lines = Vec::new();
    for (idx, _) in scored_lines.into_iter().take(4) {
        let lo = idx.saturating_sub(6);
        let hi = idx.saturating_add(16).min(lines.len());
        for i in lo..hi {
            symbol_lines.push(i);
        }
    }

    let has_focus = !diff_lines.is_empty() || !symbol_lines.is_empty();
    let effective_cap = if has_focus {
        max_bytes
    } else {
        max_bytes.max(REVIEW_FILE_GENERIC_WINDOW_BYTES)
    };

    let mut selected = BTreeSet::new();
    let mut used = 0usize;
    let try_add = |i: usize, selected: &mut BTreeSet<usize>, used: &mut usize| -> bool {
        if selected.contains(&i) {
            return true;
        }
        let line_len = format!("L{}: {}\n", i + 1, lines[i]).len();
        if *used + line_len > effective_cap {
            return false;
        }
        *used += line_len;
        selected.insert(i);
        true
    };

    for i in keep_header {
        try_add(i, &mut selected, &mut used);
    }
    if has_focus {
        for i in diff_lines {
            try_add(i, &mut selected, &mut used);
        }
        for i in symbol_lines {
            try_add(i, &mut selected, &mut used);
        }
    } else {
        for i in 0..25.min(lines.len()) {
            try_add(i, &mut selected, &mut used);
        }
    }
    if used + 64 < effective_cap {
        for (i, line) in lines.iter().enumerate() {
            if is_skeleton_decl_line(line.trim()) {
                try_add(i, &mut selected, &mut used);
            }
        }
    }

    let mut out = String::new();
    let mut prev: Option<usize> = None;
    for i in selected {
        if let Some(p) = prev {
            if i > p + 1 {
                out.push_str("…\n");
            }
        }
        out.push_str(&format!("L{}: {}\n", i + 1, lines[i]));
        prev = Some(i);
    }
    out.trim_end().to_owned()
}

pub(super) fn budget_need_read_excerpt(
    source: &str,
    query: &str,
    file_path: &str,
    max_bytes: usize,
) -> String {
    if source.len() <= max_bytes {
        evidence::numbered_lines(source)
    } else {
        budget_review_file_excerpt(source, None, query, file_path, max_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l0_to_l4_cost_predictions_and_rotation_match_design_tiers() {
        let l0 = evaluate_call_budget("L0", "host", "状态", false, false, false, None, None);
        assert_eq!(l0.design_budget_tokens, DESIGN_L0_HOST);
        assert_eq!(l0.estimated_total_tokens, 0);
        assert_eq!(l0.expected_tool_calls, 0);
        assert!(!l0.upgrade_blocked);

        let l1 = evaluate_call_budget("L1", "light", "翼宽是多少", false, false, false, None, None);
        assert_eq!(l1.design_budget_tokens, DESIGN_L1_LIGHT_QA);
        assert_eq!(l1.to_json().as_object().unwrap().len(), 8);

        let l2 = evaluate_call_budget("L2", "controlled", "x", false, true, false, None, None);
        assert_eq!(l2.design_budget_tokens, DESIGN_L2_LIGHT_EDIT);
        assert!(l2.upgrade_blocked);

        let l4_rev = evaluate_call_budget("L4", "light", "review", true, false, true, Some(15_000), None);
        assert_eq!(l4_rev.tier, "L4");
        assert_eq!(l4_rev.design_budget_tokens, DESIGN_L4_LIGHT_REVIEW);
        assert!(l4_rev.upgrade_blocked);

        let (_, _, rotate_small) = estimate_native_vs_resume_cost(100, 2, Some(1_000), None);
        let (_, _, rotate_large) = estimate_native_vs_resume_cost(100, 2, Some(12_000), None);
        assert!(!rotate_small);
        assert!(rotate_large);
    }

    #[test]
    fn exact_sha_idf_unique_anchor_beats_frequent_type_names() {
        let filler = "    public static func helper(_ lang: AppLanguage) -> String { \"x\" }\n".repeat(130);
        let target_line = "    public static func allClear(_ lang: AppLanguage) -> String { lang == .zhHans ? \"已清空\" : \"All clear\" }\n";
        let tail = "    public static func tailHelper(_ lang: AppLanguage) -> String { \"tail\" }\n".repeat(200);
        let source = format!("public enum L10n {{\n{filler}{target_line}{tail}}}\n");
        assert!(source.len() > 20_000);

        let goal = "只修改 Localization.swift，在以四个空格及 public static func allClear( 开头的行的行首之前插入文本，插入文本为 \"    public static func foo(_ lang: AppLanguage) -> String { \\\"bar\\\" }\\n\"";
        let frag = select_exact_sha_fragment(&source, "Sources/TodoNotchCore/Localization.swift", goal).unwrap();
        assert!(frag.len() <= EXACT_SHA_FOCUSED_BYTES + 256, "len={}", frag.len());
        assert!(frag.contains("public static func allClear("));
        assert_eq!(source.find(frag).is_some(), true);

        // Non-unique anchor falls back cleanly to the 4,096-byte window.
        let ambig = "只修改 Localization.swift，包含 helper 的位置";
        let frag_fb = select_exact_sha_fragment(&source, "Sources/TodoNotchCore/Localization.swift", ambig).unwrap();
        assert!(frag_fb.len() > EXACT_SHA_FOCUSED_BYTES);
        assert!(frag_fb.len() <= EXACT_SHA_FALLBACK_BYTES);
    }

    #[test]
    fn review_and_attachment_windows_preserve_tail_facts_and_holistic_fallback() {
        let head = "import Foundation\npublic enum RetryRules {\n".to_owned();
        let pad = "    public static func padLine() -> Bool { false }\n".repeat(160);
        let body = "    public static func isUnconfirmed(_ status: String) -> Bool { status == \"unknown\" }\n    public static func occupiesRunSlot(_ status: String) -> Bool {\n        status == \"stopping\" || isUnconfirmed(status)\n    }\n}\n";
        let src = format!("{head}{pad}{body}");
        assert!(src.len() > 8_000);

        let excerpt = budget_review_file_excerpt(
            &src,
            None,
            "occupiesRunSlot 在 stopping 时返回什么？",
            "Sources/TodoNotchCore/RetryExecution.swift",
            REVIEW_FILE_WINDOW_BYTES,
        );
        assert!(excerpt.contains("import Foundation"));
        assert!(excerpt.contains("isUnconfirmed"));
        assert!(excerpt.contains("occupiesRunSlot"));
        assert!(excerpt.len() <= REVIEW_FILE_WINDOW_BYTES);

        let nr = budget_need_read_excerpt(&src, "occupiesRunSlot stopping", "Sources/TodoNotchCore/RetryExecution.swift", 8_192);
        assert!(nr.contains("occupiesRunSlot"));
        assert!(nr.contains("isUnconfirmed"));

        assert!(is_holistic_attachment_query("请总结这份 README 文档"));
        assert!(attachment_window_cap("请总结这份 README 文档", false).is_none());
        assert_eq!(attachment_window_cap("默认勿扰时段是多少？", false), Some(ATTACHMENT_WINDOW_QA_BYTES));
        assert_eq!(attachment_window_cap("唤醒宽限期分钟数", true), Some(ATTACHMENT_WINDOW_REVIEW_BYTES));

        // High-score exact match near tail must beat low-score stem match near line 10.
        let low_stem = "    public static func genericHelper() -> Bool { true }\n";
        let hi_src = format!(
            "import Foundation\npublic enum S {{\n{low_stem}{}{}\n}}\n",
            "    let pad = \"1234567890abcdef1234567890abcdef\"\n".repeat(60),
            "    public static func targetExactSymbol() -> Bool { true }\n"
        );
        let prioritized = budget_review_file_excerpt(&hi_src, None, "generic targetExactSymbol", "S.swift", 600);
        assert!(prioritized.contains("targetExactSymbol"), "got:\n{prioritized}");
    }

    #[test]
    fn prelaunch_and_second_call_budget_gates_prevent_overrun_without_breaking_first_call() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE swarm_turn_runs(run_id TEXT, turn_id TEXT);
             CREATE TABLE swarm_events(run_id TEXT, kind TEXT, payload_json TEXT);
             CREATE TABLE swarm_group_messages(turn_id TEXT, sender_type TEXT, telemetry_json TEXT);",
        )
        .unwrap();
        // used == 0 must allow first call so receipt-time BUDGET_EXCEEDED stays intact.
        assert!(turn_budget_already_exhausted(&conn, "t1", Some(1)).unwrap().is_none());

        conn.execute(
            "INSERT INTO swarm_turn_runs(run_id,turn_id) VALUES('r1','t1')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO swarm_events(run_id,kind,payload_json) VALUES('r1','finished',?1)",
            [json!({"telemetry":{"usage":{"totalTokens":600}}}).to_string()],
        )
        .unwrap();
        assert_eq!(
            turn_budget_already_exhausted(&conn, "t1", Some(500)).unwrap(),
            Some((600, 500))
        );
        assert!(turn_budget_already_exhausted(&conn, "t1", Some(1_000)).unwrap().is_none());

        let u1_ok = json!({"totalTokens": 400});
        let u1_partial = json!({"totalTokens": 400, "partial": true});
        assert!(!can_afford_second_light_call(0, &u1_partial, "hi", 128, Some(10_000), None));
        assert!(!can_afford_second_light_call(0, &u1_ok, "hi", 128, Some(500), None));
        assert!(!can_afford_second_light_call(800, &u1_ok, "hi", 128, Some(2_000), Some(1_200)));
        assert!(can_afford_second_light_call(100, &u1_ok, "hi", 128, Some(2_000), Some(2_000)));

        // Partial finished event must fail closed when max_total_tokens is configured.
        conn.execute("INSERT INTO swarm_turn_runs(run_id,turn_id) VALUES('r2','t2')", [])
            .unwrap();
        conn.execute(
            "INSERT INTO swarm_events(run_id,kind,payload_json) VALUES('r2','finished',?1)",
            [json!({"telemetry":{"usage":{"totalTokens":100,"partial":true}}}).to_string()],
        )
        .unwrap();
        assert!(turn_budget_already_exhausted(&conn, "t2", Some(500)).is_err());
    }
}
