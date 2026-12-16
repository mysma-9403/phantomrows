//! Rendering findings for a terminal, a pull request, or another program.

use crate::capabilities::Capabilities;
use crate::rules::{Finding, RuleId, Severity, thousands};
use owo_colors::OwoColorize;
use serde::Serialize;
use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Coloured, for a person at a terminal.
    Terminal,
    /// A sticky pull-request comment.
    Markdown,
    /// Machine readable.
    Json,
    /// GitHub Actions workflow commands, which become inline annotations.
    GithubActions,
}

impl Format {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "terminal" | "text" => Self::Terminal,
            "markdown" | "md" => Self::Markdown,
            "json" => Self::Json,
            "github" | "github-actions" => Self::GithubActions,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub engine: String,
    pub queries_checked: usize,
    pub findings: Vec<Finding>,
    pub capability_summary: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub capability_notes: Vec<String>,
}

impl Report {
    pub fn new(caps: &Capabilities, queries_checked: usize, findings: Vec<Finding>) -> Self {
        Self {
            engine: caps.engine.to_string(),
            queries_checked,
            findings,
            capability_summary: caps.summary(),
            capability_notes: caps.notes.iter().map(|s| s.to_string()).collect(),
        }
    }

    pub fn errors(&self) -> usize {
        self.count(Severity::Error)
    }

    pub fn warnings(&self) -> usize {
        self.count(Severity::Warning)
    }

    fn count(&self, s: Severity) -> usize {
        self.findings.iter().filter(|f| f.severity == s).count()
    }

    pub fn failed(&self) -> bool {
        self.errors() > 0
    }

    pub fn render(&self, format: Format) -> String {
        match format {
            Format::Terminal => self.render_terminal(),
            Format::Markdown => self.render_markdown(),
            Format::Json => serde_json::to_string_pretty(self)
                .unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}")),
            Format::GithubActions => self.render_github(),
        }
    }

    fn render_terminal(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{}", self.capability_summary.dimmed());
        if self.findings.is_empty() {
            let _ = writeln!(
                out,
                "{} {} queries checked, nothing to report",
                "ok".green().bold(),
                self.queries_checked
            );
            return out;
        }
        for f in &self.findings {
            let tag = match f.severity {
                Severity::Error => "error".red().bold().to_string(),
                Severity::Warning => "warn".yellow().bold().to_string(),
                Severity::Info => "info".blue().bold().to_string(),
            };
            let _ = writeln!(
                out,
                "{tag} {} {} {}",
                f.query.bold(),
                format_args!("[{}]", f.rule).dimmed(),
                f.message
            );
            if let Some(detail) = &f.detail {
                if !detail.is_empty() {
                    let _ = writeln!(out, "      {}", detail.dimmed());
                }
            }
            if let (Some(b), Some(h)) = (&f.base_shape, &f.head_shape) {
                if b != h {
                    let _ = writeln!(out, "      {} {}", "baseline:".dimmed(), b.summary());
                    let _ = writeln!(out, "      {} {}", "this PR: ".dimmed(), h.summary());
                }
            }
        }
        let _ = writeln!(
            out,
            "\n{} checked, {} error(s), {} warning(s)",
            self.queries_checked,
            self.errors(),
            self.warnings()
        );
        out
    }

    fn render_markdown(&self) -> String {
        let mut out = String::new();
        // Marker so the Action can update one comment instead of posting more.
        out.push_str("<!-- phantomrows:report -->\n");
        let headline = if self.failed() {
            format!("### phantomrows: {} blocking finding(s)", self.errors())
        } else if self.warnings() > 0 {
            format!("### phantomrows: {} warning(s)", self.warnings())
        } else {
            "### phantomrows: no plan regressions".to_string()
        };
        let _ = writeln!(out, "{headline}\n");
        let _ = writeln!(
            out,
            "{} queries checked against a zero-row shadow database. {}.\n",
            self.queries_checked, self.capability_summary
        );
        let changed: Vec<&Finding> = self
            .findings
            .iter()
            .filter(|f| f.severity != Severity::Info)
            .collect();
        let unchanged = self.findings.len() - changed.len();

        if !changed.is_empty() {
            let _ = writeln!(out, "| | query | rule | what changed |");
            let _ = writeln!(out, "|:--:|---|---|---|");
            for f in &changed {
                let icon = match f.severity {
                    Severity::Error => "🔴",
                    Severity::Warning => "🟡",
                    Severity::Info => "ℹ️",
                };
                let _ = writeln!(
                    out,
                    "| {icon} | `{}` | `{}` | {} |",
                    f.query,
                    f.rule,
                    f.message.replace('|', "\\|")
                );
            }
            out.push('\n');
            // One diff per query: several rules fire on the same plan change
            // and repeating the identical diff makes the comment unreadable.
            let mut shown = std::collections::BTreeSet::new();
            for f in &self.findings {
                if let (Some(b), Some(h)) = (&f.base_shape, &f.head_shape) {
                    if b != h && shown.insert(f.query.clone()) {
                        let _ = writeln!(
                            out,
                            "<details><summary><code>{}</code> plan diff</summary>\n",
                            f.query
                        );
                        let _ = writeln!(out, "```diff");
                        for line in diff_lines(&b.0, &h.0) {
                            let _ = writeln!(out, "{line}");
                        }
                        let _ = writeln!(out, "```\n</details>\n");
                    }
                }
            }
        }
        if unchanged > 0 {
            let _ = writeln!(
                out,
                "<details><summary>{unchanged} note(s) about queries this pull request did not \
                 change</summary>\n"
            );
            for f in self
                .findings
                .iter()
                .filter(|f| f.severity == Severity::Info)
            {
                let _ = writeln!(out, "- `{}` {}: {}", f.query, f.rule, f.message);
            }
            let _ = writeln!(out, "\n</details>\n");
        }
        if !self.capability_notes.is_empty() {
            let _ = writeln!(
                out,
                "<details><summary>What this engine cannot check</summary>\n"
            );
            for note in &self.capability_notes {
                let _ = writeln!(out, "- {note}");
            }
            let _ = writeln!(out, "\n</details>");
        }
        out
    }

    fn render_github(&self) -> String {
        let mut out = String::new();
        for f in &self.findings {
            let level = match f.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info => "notice",
            };
            let msg = format!("[{}] {}: {}", f.rule, f.query, f.message);
            let _ = writeln!(out, "::{level} title=phantomrows::{}", escape_ga(&msg));
        }
        let _ = writeln!(
            out,
            "::notice title=phantomrows::{} queries checked, {} error(s), {} warning(s)",
            self.queries_checked,
            self.errors(),
            self.warnings()
        );
        out
    }
}

fn escape_ga(s: &str) -> String {
    s.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// A line diff good enough for a plan tree, without pulling in a diff crate.
fn diff_lines(base: &str, head: &str) -> Vec<String> {
    let b: Vec<&str> = base.lines().collect();
    let h: Vec<&str> = head.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let mut j = 0;
    while i < b.len() || j < h.len() {
        match (b.get(i), h.get(j)) {
            (Some(x), Some(y)) if x == y => {
                out.push(format!("  {x}"));
                i += 1;
                j += 1;
            }
            (Some(x), Some(y)) => {
                out.push(format!("- {x}"));
                out.push(format!("+ {y}"));
                i += 1;
                j += 1;
            }
            (Some(x), None) => {
                out.push(format!("- {x}"));
                i += 1;
            }
            (None, Some(y)) => {
                out.push(format!("+ {y}"));
                j += 1;
            }
            (None, None) => break,
        }
    }
    out
}

/// Shared helper so the CLI can print row counts the same way findings do.
pub fn format_rows(v: f64) -> String {
    thousands(v)
}

/// Every rule name, for `--help` text.
pub fn rule_names() -> Vec<&'static str> {
    RuleId::all().iter().map(|r| r.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::Engine;
    use crate::plan::{PlanNode, Shape};

    fn finding(sev: Severity, rule: RuleId) -> Finding {
        Finding {
            rule,
            severity: sev,
            query: "q05-range-narrow".into(),
            message: "reads all of orders at production scale: 5 000 000 estimated rows".into(),
            detail: Some("no index applies".into()),
            base_shape: Some(Shape("Aggregate\n  Index Scan rel=orders index=i\n".into())),
            head_shape: Some(Shape("Aggregate\n  Seq Scan rel=orders\n".into())),
        }
    }

    fn report(findings: Vec<Finding>) -> Report {
        Report::new(&Capabilities::for_engine(Engine::Postgres), 12, findings)
    }

    #[test]
    fn a_clean_run_says_so_and_does_not_fail() {
        let r = report(vec![]);
        assert!(!r.failed());
        assert!(r.render(Format::Terminal).contains("nothing to report"));
        assert!(r.render(Format::Markdown).contains("no plan regressions"));
    }

    #[test]
    fn markdown_carries_the_sticky_comment_marker() {
        let md =
            report(vec![finding(Severity::Error, RuleId::FullScanLarge)]).render(Format::Markdown);
        assert!(md.starts_with("<!-- phantomrows:report -->"));
        assert!(md.contains("1 blocking finding"));
        assert!(md.contains("🔴"));
    }

    #[test]
    fn markdown_renders_a_plan_diff() {
        let md = report(vec![finding(Severity::Error, RuleId::IndexLost)]).render(Format::Markdown);
        assert!(md.contains("```diff"));
        assert!(md.contains("- Aggregate") || md.contains("  Aggregate"));
        assert!(md.contains("+   Seq Scan rel=orders"));
    }

    #[test]
    fn unchanged_notes_are_folded_away_so_the_table_stays_readable() {
        let mut info = finding(Severity::Info, RuleId::FullScanLarge);
        info.query = "q09-group-by".into();
        info.message = "reads all 500 000 rows of orders, as the baseline already did".into();
        info.base_shape = None;
        info.head_shape = None;
        let md = report(vec![finding(Severity::Error, RuleId::IndexLost), info])
            .render(Format::Markdown);
        assert_eq!(md.matches("| 🔴 |").count(), 1);
        assert!(
            !md.contains("| ℹ️ |"),
            "info findings do not belong in the table"
        );
        assert!(md.contains("1 note(s) about queries this pull request did not change"));
        assert!(md.contains("`q09-group-by`"), "but they are still reported");
    }

    #[test]
    fn the_same_plan_change_is_diffed_once() {
        let md = report(vec![
            finding(Severity::Error, RuleId::IndexLost),
            finding(Severity::Warning, RuleId::PlanShapeChanged),
            finding(Severity::Warning, RuleId::CostRatio),
        ])
        .render(Format::Markdown);
        assert_eq!(md.matches("plan diff").count(), 1, "{md}");
        assert_eq!(md.matches("| 🔴 |").count(), 1);
        assert_eq!(md.matches("| 🟡 |").count(), 2);
    }

    #[test]
    fn github_annotations_are_escaped() {
        let mut f = finding(Severity::Error, RuleId::FullScanLarge);
        f.message = "line one\nline two 100%".into();
        let ga = report(vec![f]).render(Format::GithubActions);
        assert!(ga.contains("%0A"), "{ga}");
        assert!(ga.contains("100%25"), "{ga}");
        assert!(ga.starts_with("::error title=phantomrows::"));
    }

    #[test]
    fn json_is_machine_readable() {
        let json = report(vec![finding(Severity::Warning, RuleId::CostRatio)]).render(Format::Json);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["queries_checked"], 12);
        assert_eq!(v["findings"][0]["rule"], "cost-ratio");
        assert_eq!(v["findings"][0]["severity"], "warning");
    }

    #[test]
    fn mysql_reports_carry_the_limitations() {
        let caps = Capabilities::for_engine(Engine::Mysql);
        let r = Report::new(&caps, 12, vec![]);
        let md = r.render(Format::Markdown);
        assert!(md.contains("scan detection only"));
        assert!(md.contains("What this engine cannot check"));
        assert!(md.contains("records_in_range"));
    }

    #[test]
    fn diff_marks_the_changed_line() {
        let d = diff_lines("a\nb\n", "a\nc\n");
        assert_eq!(d, ["  a", "- b", "+ c"]);
    }

    #[test]
    fn diff_handles_different_lengths() {
        assert_eq!(diff_lines("a\n", "a\nb\n"), ["  a", "+ b"]);
        assert_eq!(diff_lines("a\nb\n", "a\n"), ["  a", "- b"]);
    }

    #[test]
    fn format_names_parse() {
        assert_eq!(Format::parse("github"), Some(Format::GithubActions));
        assert_eq!(Format::parse("MD"), Some(Format::Markdown));
        assert_eq!(Format::parse("xml"), None);
    }

    #[test]
    fn unused_helpers_stay_wired_up() {
        assert_eq!(format_rows(1_000.0), "1 000");
        assert!(rule_names().contains(&"index-lost"));
        let _ = PlanNode::new("x");
    }
}
