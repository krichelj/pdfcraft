//! `cargo xtask fork-workflows [--upstream <ref>] [--check]`: upstream's workflows, converted to run
//! on the fork's own runners (docs/fork/upstream-workflows.md).
//!
//! A hosted Linux job moves unchanged into a container of a public clone of GitHub's runner image,
//! on the `[self-hosted, linux, hosted-image]` pool. A job no own machine can run (macOS, Windows,
//! Arm, a matrix runner), one that needs a secret the fork lacks, one guarded to upstream's own
//! repository, and every job that needs one of those, is left out with its reason. Reusable calls
//! into storytold/craft-common-actions are copied in as `craft-<name>.yml` and converted by the same
//! rules; every `@<branch>` ref into that repository is pinned to one resolved commit.
//!
//! The files are edited as text (upstream's comments stay) through a strict scanner of block-style
//! YAML that refuses any form it does not understand, rather than guess: a refused workflow is left
//! out with the reason, and actionlint (Packaging lint) checks every file written.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

/// The fork's own workflows: never converted, never removed.
pub const FORK_WORKFLOWS: &[&str] =
    &["ci.yml", "own-runners-guard.yml", "packaging-lint.yml", "release.yml", "sync-upstream.yml", "fork-automation.yml", "auto-merge.yml"];

/// The runner labels a converted Linux job asks for.
pub const HOSTED_IMAGE_RUNS_ON: &str = "[self-hosted, linux, hosted-image]";

/// Where the shared reusable workflows and composite actions live.
const SHARED_REPO: &str = "storytold/craft-common-actions";

/// The image a converted job runs in, by the hosted label it asked for.
fn image_for(label: &str) -> &'static str {
    if label.starts_with("ubuntu-22.04") { "catthehacker/ubuntu:full-22.04" } else { "catthehacker/ubuntu:full-24.04" }
}

/// Container options: KVM for VM-based jobs, and caps so one job cannot starve the shared host.
/// Never `--privileged` (a pull request's code would be root on the host).
const CONTAINER_OPTIONS: &str = "--user root --device /dev/kvm --cpus 64 --memory 128g --pids-limit 65536";

/// Only the fork's own pull requests run converted jobs; upstream's `if:` stays and is combined.
const FORK_GUARD: &str = "github.event_name != 'pull_request' || github.event.pull_request.head.repo.full_name == github.repository";

/// What the conversion needs to know about the fork.
pub struct Fork<'a> {
    /// Secret names the fork holds.
    pub secrets: &'a BTreeSet<String>,
    /// The resolved commit of the shared repository's ref every call and composite is pinned to.
    pub shared_commit: &'a str,
}

/// One left-out job or workflow and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    pub what: String,
    pub why: String,
}

/// A converted file: its new text, the shared reusable workflows it calls (by name), and what was
/// left out of it.
#[derive(Debug, Default)]
pub struct Converted {
    pub text: String,
    pub calls: Vec<String>,
    pub removed: Vec<Removed>,
    pub jobs_kept: usize,
}

/// A top-level key's line range in `lines` (`start` is the key's line; `end` is exclusive).
#[derive(Debug, Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn blank_or_comment(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with('#')
}

/// The keys at exactly `ind` columns inside `within`, with their spans (a key's span runs to the
/// next line at `ind` or less that is not blank or a comment).
fn keys_at(lines: &[&str], within: Span, ind: usize) -> Result<Vec<(String, Span)>> {
    let mut out: Vec<(String, Span)> = Vec::new();
    let mut i = within.start;
    while i < within.end {
        let line = lines[i];
        if blank_or_comment(line) {
            i += 1;
            continue;
        }
        let n = indent(line);
        if n < ind {
            break;
        }
        if n == ind {
            let t = line.trim_start();
            if t.starts_with('-') || t.starts_with('{') || t.starts_with('[') {
                bail!("line {}: a flow-style or list item where a key was expected", i + 1);
            }
            let Some((key, _)) = t.split_once(':') else { bail!("line {}: not a `key:` line", i + 1) };
            if let Some(last) = out.last_mut() {
                last.1.end = i;
            }
            out.push((key.trim().trim_matches('"').trim_matches('\'').to_string(), Span { start: i, end: within.end }));
        }
        i += 1;
    }
    // A span ends before its trailing blank lines and comments, so an insertion lands inside it.
    for (_, s) in &mut out {
        while s.end > s.start + 1 && blank_or_comment(lines[s.end - 1]) {
            s.end -= 1;
        }
    }
    Ok(out)
}

/// The indent of the first non-blank line after `span.start` inside `span`, if any.
fn child_indent(lines: &[&str], span: Span) -> Option<usize> {
    lines.get(span.start + 1..span.end)?.iter().find(|l| !blank_or_comment(l)).map(|l| indent(l))
}

/// The scalar after `key:` on the key's own line (`None` when the value is a block below it).
fn inline_value(line: &str) -> Option<&str> {
    let (_, v) = line.split_once(':')?;
    let v = v.split(" #").next().unwrap_or(v).trim();
    (!v.is_empty()).then_some(v)
}

fn unquote(v: &str) -> &str {
    v.trim_matches('"').trim_matches('\'')
}

/// Every `secrets.NAME` the text reads, except the token every run has.
fn secrets_read(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = text;
    while let Some(at) = rest.find("secrets.") {
        rest = &rest[at + "secrets.".len()..];
        let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        if !name.is_empty() && name != "GITHUB_TOKEN" {
            out.insert(name);
        }
    }
    out
}

/// The job names a `needs:` lists (inline scalar, inline list, or block list).
fn needs_of(lines: &[&str], job: Span) -> Result<Vec<String>> {
    let keys = children(lines, job)?;
    let Some((_, span)) = keys.iter().find(|(k, _)| k == "needs") else { return Ok(Vec::new()) };
    if let Some(v) = inline_value(lines[span.start]) {
        let v = v.trim_start_matches('[').trim_end_matches(']');
        return Ok(v.split(',').map(|s| unquote(s.trim()).to_string()).filter(|s| !s.is_empty()).collect());
    }
    Ok(lines[span.start + 1..span.end]
        .iter()
        .filter(|l| !blank_or_comment(l))
        .map(|l| unquote(l.trim().trim_start_matches('-').trim()).to_string())
        .collect())
}

/// Why a hosted runner label can't move to the own Linux pool, or `None` when it can.
fn runner_refusal(value: &str) -> Option<String> {
    let v = unquote(value.trim());
    if v.contains("${{") {
        return Some(format!("its runner `{v}` is an expression (a matrix or an input) the converter does not resolve yet"));
    }
    if v.starts_with('[') || v.starts_with('{') {
        return Some(format!("its runner `{v}` is a label set or group, not a hosted image"));
    }
    if v.starts_with("macos") {
        return Some(format!("it needs a macOS machine (`{v}`), and no own macOS runner is registered"));
    }
    if v.starts_with("windows") {
        return Some(format!("it needs a Windows machine (`{v}`), and no own Windows runner is registered"));
    }
    if v.contains("-arm") {
        return Some(format!("it needs an Arm machine (`{v}`), and the own Linux pool is x86_64"));
    }
    if !v.starts_with("ubuntu-") {
        return Some(format!("its runner `{v}` is not a hosted image the converter knows"));
    }
    None
}

/// The text inside `${{ ... }}`, or the expression itself when it is bare.
fn bare_expr(v: &str) -> &str {
    let v = unquote(v.trim());
    v.strip_prefix("${{").and_then(|s| s.strip_suffix("}}")).map(str::trim).unwrap_or(v)
}

/// Why job `span` can't run on the own runners, or `None` when it can (a shared reusable workflow it
/// calls is pushed onto `calls`).
fn why_left_out(
    lines: &[&str],
    span: Span,
    fork: &Fork,
    callee_jobs: &dyn Fn(&str) -> Option<usize>,
    calls: &mut Vec<String>,
) -> Result<Option<String>> {
    let body = text_of(lines, span);
    let keys = children(lines, span)?;
    let missing: Vec<String> = secrets_read(&body).into_iter().filter(|s| !fork.secrets.contains(s)).collect();
    if !missing.is_empty() {
        return Ok(Some(format!("it reads secrets the fork does not hold: {}", missing.join(", "))));
    }
    if let Some((_, s)) = keys.iter().find(|(k, _)| k == "if")
        && text_of(lines, *s).contains("github.repository == 'storytold/")
    {
        return Ok(Some("it runs only in upstream's own repository (its `if:` checks the repository)".into()));
    }
    if let Some((_, s)) = keys.iter().find(|(k, _)| k == "uses") {
        let v = inline_value(lines[s.start]).unwrap_or_default();
        return Ok(match shared_workflow(v) {
            Some(callee) => match callee_jobs(&callee) {
                Some(n) if n > 0 => {
                    calls.push(callee);
                    None
                }
                _ => Some(format!("the shared workflow it calls (`{callee}`) has no job the own runners can run")),
            },
            None => Some(format!("it calls `{v}`, a reusable workflow outside {SHARED_REPO}")),
        });
    }
    let Some((_, s)) = keys.iter().find(|(k, _)| k == "runs-on") else { return Ok(Some("it has neither `runs-on:` nor `uses:`".into())) };
    let Some(v) = inline_value(lines[s.start]) else { return Ok(Some("its `runs-on:` is a block the converter does not read".into())) };
    if let Some(why) = runner_refusal(v) {
        return Ok(Some(why));
    }
    if keys.iter().any(|(k, _)| k == "container" || k == "services") {
        return Ok(Some("it has its own `container:` or `services:`, which the hosted-image container cannot nest".into()));
    }
    Ok(None)
}

/// Convert one workflow file. `callee` says it is a reusable workflow (`on: workflow_call`), whose
/// triggers stay; a top-level workflow keeps only `workflow_dispatch` until its triggers are proven
/// (`keep_triggers`).
pub fn convert(text: &str, fork: &Fork, callee_jobs: &dyn Fn(&str) -> Option<usize>, keep_triggers: bool) -> Result<Converted> {
    let lines: Vec<&str> = text.lines().collect();
    let all = Span { start: 0, end: lines.len() };
    let top = keys_at(&lines, all, 0)?;
    let Some((_, jobs_span)) = top.iter().find(|(k, _)| k == "jobs").map(|(_, s)| ((), *s)) else { bail!("no `jobs:`") };
    let job_ind = child_indent(&lines, jobs_span).context("`jobs:` is empty")?;
    let jobs = keys_at(&lines, Span { start: jobs_span.start + 1, end: jobs_span.end }, job_ind)?;
    let is_callee = top.iter().any(|(k, s)| (k == "on" || k == "true") && text_of(&lines, *s).contains("workflow_call"));

    let mut out = Converted::default();
    let mut dropped: BTreeMap<String, String> = BTreeMap::new();
    for (name, span) in &jobs {
        if let Some(why) = why_left_out(&lines, *span, fork, callee_jobs, &mut out.calls)? {
            dropped.insert(name.clone(), why);
        }
    }
    // Every job that needs a left-out one goes too, until nothing changes.
    loop {
        let mut more = Vec::new();
        for (name, span) in &jobs {
            if dropped.contains_key(name) {
                continue;
            }
            let needs = needs_of(&lines, *span)?;
            let body = text_of(&lines, *span);
            if let Some(gone) = needs.iter().find(|n| dropped.contains_key(*n)) {
                more.push((name.clone(), format!("it needs `{gone}`, which is left out")));
            } else if let Some(gone) = dropped.keys().find(|g| body.contains(&format!("needs.{g}."))) {
                more.push((name.clone(), format!("it reads the outputs of `{gone}`, which is left out")));
            }
        }
        if more.is_empty() {
            break;
        }
        dropped.extend(more);
    }
    // A reusable workflow's outputs must not name a left-out job.
    if is_callee && let Some((_, on)) = top.iter().find(|(k, _)| k == "on") {
        let on_text = text_of(&lines, *on);
        if let Some(gone) = dropped.keys().find(|g| on_text.contains(&format!("jobs.{g}."))) {
            bail!("its `workflow_call` outputs read job `{gone}`, which is left out");
        }
    }

    // Rebuild the text.
    let mut keep = vec![true; lines.len()];
    let mut replace: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut append: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (name, span) in &jobs {
        if let Some(why) = dropped.get(name) {
            for k in keep.iter_mut().take(span.end).skip(span.start) {
                *k = false;
            }
            out.removed.push(Removed { what: format!("job `{name}`"), why: why.clone() });
            continue;
        }
        out.jobs_kept += 1;
        let ci = child_indent(&lines, *span).unwrap_or(job_ind + 2);
        let keys = children(&lines, *span)?;
        let pad = " ".repeat(ci);
        if let Some((_, s)) = keys.iter().find(|(k, _)| k == "uses") {
            let v = inline_value(lines[s.start]).unwrap_or_default();
            if let Some(callee) = shared_workflow(v) {
                replace.insert(s.start, vec![format!("{pad}uses: ./.github/workflows/craft-{callee}.yml")]);
            }
            continue;
        }
        let (_, ro) = keys.iter().find(|(k, _)| k == "runs-on").map(|(_, s)| ((), *s)).context("checked above")?;
        let label = unquote(inline_value(lines[ro.start]).unwrap_or_default());
        replace.insert(
            ro.start,
            vec![
                format!("{pad}runs-on: {HOSTED_IMAGE_RUNS_ON}"),
                format!("{pad}# fork: upstream asked for `{label}`; this is a clone of that image (docs/fork/upstream-workflows.md)."),
                format!("{pad}container:"),
                format!("{pad}  image: {}", image_for(label)),
                format!("{pad}  options: {CONTAINER_OPTIONS}"),
            ],
        );
        match keys.iter().find(|(k, _)| k == "if") {
            Some((_, s)) => {
                let Some(v) = inline_value(lines[s.start]) else { bail!("job `{name}`: a multi-line `if:` the converter does not combine") };
                if v.starts_with('|') || v.starts_with('>') {
                    bail!("job `{name}`: a multi-line `if:` the converter does not combine");
                }
                replace.insert(s.start, vec![format!("{pad}if: ${{{{ ({}) && ({FORK_GUARD}) }}}}", bare_expr(v))]);
            }
            None => replace.entry(ro.start).or_default().push(format!("{pad}if: ${{{{ {FORK_GUARD} }}}}")),
        }
        if let Some((_, steps)) = keys.iter().find(|(k, _)| k == "steps") {
            let si = child_indent(&lines, *steps).context("empty `steps:`")?;
            let sp = " ".repeat(si);
            append.insert(
                steps.end - 1,
                vec![
                    format!("{sp}# fork: the container runs as root; give its files back so the runner's next job can clean them."),
                    format!("{sp}- name: Give the workspace back to the runner"),
                    format!("{sp}  if: always()"),
                    format!("{sp}  run: chown -R \"$(stat -c %u:%g \"$GITHUB_WORKSPACE/..\")\" \"$GITHUB_WORKSPACE\" \"$HOME\" || true"),
                ],
            );
        }
    }
    for (name, why) in &dropped {
        if !jobs.iter().any(|(n, _)| n == name) {
            out.removed.push(Removed { what: format!("job `{name}`"), why: why.clone() });
        }
    }
    // Triggers: a top-level workflow runs only when dispatched until its triggers are proven.
    if !is_callee
        && !keep_triggers
        && let Some((_, on)) = top.iter().find(|(k, _)| k == "on")
    {
        let on_text = text_of(&lines, *on);
        for k in keep.iter_mut().take(on.end).skip(on.start) {
            *k = false;
        }
        let mut new = vec![
            "# fork: dispatch only until each of upstream's triggers is proven green here (docs/fork/upstream-workflows.md).".to_string(),
            "on:".to_string(),
        ];
        // Keep upstream's dispatch inputs, which its jobs read.
        let on_lines: Vec<&str> = on_text.lines().collect();
        if let Some(at) = on_lines.iter().position(|l| l.trim_start().starts_with("workflow_dispatch:")) {
            let ind = indent(on_lines[at]);
            new.push(format!("  {}", on_lines[at].trim_start()));
            for l in on_lines.iter().skip(at + 1) {
                if !blank_or_comment(l) && indent(l) <= ind {
                    break;
                }
                new.push(format!("  {}", l.get(ind..).unwrap_or(l.trim_start())));
            }
        } else {
            new.push("  workflow_dispatch:".to_string());
        }
        replace.insert(on.start, new);
        keep[on.start] = true;
    }
    for (i, line) in lines.iter().enumerate() {
        if let Some(r) = replace.get(&i) {
            if keep[i] {
                for l in r {
                    writeln!(out.text, "{l}")?;
                }
            }
        } else if keep[i] {
            writeln!(out.text, "{}", pin_shared_refs(line, fork.shared_commit))?;
        }
        if let Some(a) = append.get(&i)
            && keep[i]
        {
            for l in a {
                writeln!(out.text, "{l}")?;
            }
        }
    }
    Ok(out)
}

/// The lines under a key, without the key's own line.
fn inner(s: Span) -> Span {
    Span { start: s.start + 1, end: s.end.max(s.start + 1) }
}

/// The keys directly under `span`'s key.
fn children(lines: &[&str], span: Span) -> Result<Vec<(String, Span)>> {
    match child_indent(lines, span) {
        Some(ci) => keys_at(lines, inner(span), ci),
        None => Ok(Vec::new()),
    }
}

fn text_of(lines: &[&str], s: Span) -> String {
    lines.get(s.start..s.end).unwrap_or_default().join("\n")
}

/// `storytold/craft-common-actions/.github/workflows/<name>.yml@<ref>` -> `<name>`.
fn shared_workflow(uses: &str) -> Option<String> {
    let v = unquote(uses.trim());
    let rest = v.strip_prefix(SHARED_REPO)?.strip_prefix("/.github/workflows/")?;
    let (file, _) = rest.split_once('@')?;
    Some(file.strip_suffix(".yml").or_else(|| file.strip_suffix(".yaml"))?.to_string())
}

/// Every `storytold/craft-common-actions/...@<ref>` on `line`, pinned to `commit`.
fn pin_shared_refs(line: &str, commit: &str) -> String {
    let needle = format!("{SHARED_REPO}/");
    let Some(at) = line.find(&needle) else { return line.to_string() };
    let tail = &line[at..];
    let Some(amp) = tail.find('@') else { return line.to_string() };
    let after = &tail[amp + 1..];
    let end = after.find(|c: char| c.is_whitespace() || c == '"' || c == '\'').unwrap_or(after.len());
    format!("{}{}@{}{}", &line[..at], &tail[..amp], commit, &after[end..])
}

/// sha256 of a converted file, which a trigger proof is keyed to.
pub fn digest(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    h.finalize().iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// `cargo xtask fork-workflows`: convert every upstream workflow at `--upstream` (default
/// `upstream/main`) into `.github/workflows/`, and write the report.
pub fn run(args: &[String]) -> Result<()> {
    let root = crate::gates::root();
    let upstream = args.windows(2).find(|w| w[0] == "--upstream").map(|w| w[1].clone()).unwrap_or_else(|| "upstream/main".into());
    let flag = |name: &str| args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone());
    // `--secrets a,b` and `--shared-commit <sha>` answer offline what GitHub is otherwise asked
    // (the sync's tests run without the network).
    let secrets: BTreeSet<String> = match flag("--secrets") {
        Some(list) => list.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect(),
        None => gh(&["secret", "list", "--repo", "krichelj/pdfcraft", "--json", "name", "--jq", ".[].name"])?.lines().map(str::to_string).collect(),
    };
    let commit = match flag("--shared-commit") {
        Some(c) => c,
        None => gh(&["api", &format!("repos/{SHARED_REPO}/commits/main"), "--jq", ".sha"])?.trim().to_string(),
    };
    let fork = Fork { secrets: &secrets, shared_commit: &commit };
    let listing = git(&root, &["ls-tree", "--name-only", &format!("{upstream}:.github/workflows")])?;
    let proven = proofs(&root.join(".github/fork-workflows.toml"));
    let mut report = String::from(
        "# Upstream workflows on the fork's own runners: written by `cargo xtask fork-workflows`\n# (docs/fork/upstream-workflows.md). Do not edit by hand.\n\n",
    );
    writeln!(report, "shared_commit = \"{commit}\"\n")?;
    let mut names = Vec::new();
    // How many jobs a shared reusable workflow keeps once converted (`None`: it can't be fetched or
    // converted, or it calls another shared workflow, which is left out: one level only).
    // `--no-fetch`: no shared workflow is fetched, so every call into one is left out (tests).
    let no_fetch = args.iter().any(|a| a == "--no-fetch");
    let callee_jobs = |name: &str| -> Option<usize> {
        if no_fetch {
            return None;
        }
        let b64 = gh(&["api", &format!("repos/{SHARED_REPO}/contents/.github/workflows/{name}.yml?ref={commit}"), "--jq", ".content"]).ok()?;
        let c = convert(&decode_base64(&b64)?, &fork, &|_| None, true).ok()?;
        // A shared workflow is taken whole or not at all: one with a job left out would report a
        // result (its outputs, its `result` job) for work it never did.
        (c.calls.is_empty() && c.removed.is_empty()).then_some(c.jobs_kept)
    };
    for file in listing.lines().filter(|f| f.ends_with(".yml") || f.ends_with(".yaml")) {
        if FORK_WORKFLOWS.contains(&file) {
            continue;
        }
        let text = git(&root, &["show", &format!("{upstream}:.github/workflows/{file}")])?;
        let first = match convert(&text, &fork, &callee_jobs, false) {
            Ok(c) => c,
            Err(e) => {
                writeln!(report, "[workflow.\"{file}\"]\nstatus = \"left out\"\nwhy = \"the converter refused it: {e}\"\n")?;
                remove(&root, file)?;
                continue;
            }
        };
        let digest_now = digest(&first.text);
        let converted = if proven.get(file).is_some_and(|d| *d == digest_now) { convert(&text, &fork, &callee_jobs, true)? } else { first };
        if converted.jobs_kept == 0 {
            writeln!(report, "[workflow.\"{file}\"]\nstatus = \"left out\"\nwhy = \"no job the own runners can run\"")?;
            write_removed(&mut report, &converted.removed)?;
            remove(&root, file)?;
            continue;
        }
        for callee in &converted.calls {
            let b64 = gh(&["api", &format!("repos/{SHARED_REPO}/contents/.github/workflows/{callee}.yml?ref={commit}"), "--jq", ".content"])?;
            let t = decode_base64(&b64).context("the shared workflow's content is not base64")?;
            let c = convert(&t, &fork, &|_| None, true)?;
            write_removed_named(&mut report, &format!("craft-{callee}.yml"), &c.removed)?;
            std::fs::write(root.join(format!(".github/workflows/craft-{callee}.yml")), header(callee, &commit) + &c.text)?;
        }
        let name = text.lines().find_map(|l| l.strip_prefix("name:")).map(|n| unquote(n.trim()).to_string()).unwrap_or_else(|| file.into());
        names.push(name);
        writeln!(
            report,
            "[workflow.\"{file}\"]\nstatus = \"kept\"\ndigest = \"{}\"\ntriggers_proven = {}",
            digest_now,
            proven.get(file).is_some_and(|d| *d == digest_now)
        )?;
        write_removed(&mut report, &converted.removed)?;
        std::fs::write(root.join(".github/workflows").join(file), converted.text)?;
    }
    std::fs::write(root.join(".github/fork-workflows.toml"), report)?;
    listen_to_every_workflow(&root.join(".github/workflows"))?;
    println!("fork-workflows: kept {} upstream workflow(s): {}", names.len(), names.join(", "));
    Ok(())
}

/// The own-runners guard proves every workflow's runs, so its `workflow_run` list names every
/// workflow in the directory but itself (the guard's own check fails on one it misses).
fn listen_to_every_workflow(dir: &Path) -> Result<()> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    let mut files: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    files.sort();
    for f in files {
        let file = f.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        if !(file.ends_with(".yml") || file.ends_with(".yaml")) || file.starts_with("own-runners-guard") {
            continue;
        }
        let text = std::fs::read_to_string(&f)?;
        let name = text
            .lines()
            .find_map(|l| l.strip_prefix("name:"))
            .map(|n| unquote(n.trim()).to_string())
            .unwrap_or_else(|| format!(".github/workflows/{file}"));
        names.insert(name);
    }
    let guard = dir.join("own-runners-guard.yml");
    let text = std::fs::read_to_string(&guard)?;
    let list = names.iter().map(|n| format!("{n:?}")).collect::<Vec<_>>().join(", ");
    let mut done = false;
    let new: Vec<String> = text
        .lines()
        .map(|l| {
            if !done && l.trim_start().starts_with("workflows: [") {
                done = true;
                format!("{}workflows: [{list}]", " ".repeat(indent(l)))
            } else {
                l.to_string()
            }
        })
        .collect();
    if !done {
        bail!("{}: no `workflows: [...]` line to rewrite", guard.display());
    }
    std::fs::write(guard, new.join("\n") + "\n")?;
    Ok(())
}

fn header(callee: &str, commit: &str) -> String {
    format!(
        "# fork: {SHARED_REPO}/.github/workflows/{callee}.yml at {commit}, converted for the own runners\n# by `cargo xtask fork-workflows` (docs/fork/upstream-workflows.md). Do not edit by hand.\n"
    )
}

fn write_removed(report: &mut String, removed: &[Removed]) -> Result<()> {
    if !removed.is_empty() {
        writeln!(report, "removed = [")?;
        for r in removed {
            writeln!(report, "  [{:?}, {:?}],", r.what, r.why)?;
        }
        writeln!(report, "]")?;
    }
    writeln!(report)?;
    Ok(())
}

fn write_removed_named(report: &mut String, file: &str, removed: &[Removed]) -> Result<()> {
    if removed.is_empty() {
        return Ok(());
    }
    writeln!(report, "[workflow.\"{file}\"]\nstatus = \"copied in\"")?;
    write_removed(report, removed)
}

fn remove(root: &Path, file: &str) -> Result<()> {
    let p = root.join(".github/workflows").join(file);
    if p.exists() {
        std::fs::remove_file(p)?;
    }
    Ok(())
}

/// `file -> digest` of the workflows whose triggers are proven, from the last report.
fn proofs(path: &Path) -> BTreeMap<String, String> {
    let Ok(text) = std::fs::read_to_string(path) else { return BTreeMap::new() };
    let Ok(v) = text.parse::<toml::Table>() else { return BTreeMap::new() };
    let mut out = BTreeMap::new();
    if let Some(toml::Value::Table(w)) = v.get("workflow") {
        for (file, e) in w {
            if e.get("triggers_proven").and_then(toml::Value::as_bool) == Some(true)
                && let Some(d) = e.get("digest").and_then(toml::Value::as_str)
            {
                out.insert(file.clone(), d.to_string());
            }
        }
    }
    out
}

fn decode_base64(b64: &str) -> Option<String> {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let (mut buf, mut bits) = (0u32, 0u32);
    for c in b64.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = T.iter().position(|t| *t == c)? as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    String::from_utf8(out).ok()
}

fn gh(args: &[&str]) -> Result<String> {
    let o = std::process::Command::new("gh").args(args).output().context("gh")?;
    if !o.status.success() {
        bail!("gh {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(String::from_utf8(o.stdout)?)
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let o = std::process::Command::new("git").current_dir(root).args(args).output().context("git")?;
    if !o.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(String::from_utf8(o.stdout)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Upstream's real files (storytold/pdfcraft v0.23.0 and craft-common-actions at 5d43103c),
    /// copied verbatim: never written for the test.
    fn fixture(name: &str) -> String {
        let p = crate::gates::root().join("xtask/tests/fixtures/fork-workflows").join(name);
        std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    fn fork_with(secrets: &[&str]) -> (BTreeSet<String>, String) {
        (secrets.iter().map(|s| s.to_string()).collect(), "0123456789abcdef0123456789abcdef01234567".to_string())
    }

    fn conv(name: &str, callee: bool) -> Converted {
        let (secrets, commit) = fork_with(&["MACOS_SDKROOT"]);
        let fork = Fork { secrets: &secrets, shared_commit: &commit };
        convert(&fixture(name), &fork, &|_| Some(1), callee).unwrap()
    }

    #[test]
    fn a_hosted_linux_job_moves_into_the_image_container_on_the_own_pool() {
        let c = conv("fuzz.yml", false);
        assert_eq!(c.jobs_kept, 1, "{:?}", c.removed);
        assert!(c.text.contains("runs-on: [self-hosted, linux, hosted-image]"), "{}", c.text);
        assert!(!c.text.contains("ubuntu-latest\n"), "the hosted label is gone");
        assert!(c.text.contains("image: catthehacker/ubuntu:full-24.04"));
        assert!(c.text.contains("--device /dev/kvm") && !c.text.contains("--privileged"));
        assert!(c.text.contains("github.event.pull_request.head.repo.full_name == github.repository"), "outside PRs never run here");
        assert!(c.text.contains("name: Give the workspace back to the runner"), "the root container's files are handed back");
        // Its steps are upstream's, unchanged.
        assert!(c.text.contains("run: cargo xtask fuzz --time 900 --seed ${{ github.run_number }}"));
    }

    #[test]
    fn a_top_level_workflow_runs_only_when_dispatched_until_its_triggers_are_proven() {
        let c = conv("fuzz.yml", false);
        assert!(c.text.contains("on:\n  workflow_dispatch:\n"), "{}", c.text);
        assert!(!c.text.contains("schedule:"), "upstream's nightly schedule waits for its proof");
        let kept = conv("fuzz.yml", true);
        assert!(kept.text.contains("schedule:"), "a proven workflow keeps upstream's triggers");
    }

    #[test]
    fn a_job_guarded_to_upstreams_repository_is_left_out() {
        let c = conv("nightly-dispatch.yml", false);
        assert_eq!(c.jobs_kept, 0);
        assert!(c.removed.iter().any(|r| r.why.contains("upstream's own repository")), "{:?}", c.removed);
    }

    #[test]
    fn a_job_reading_a_secret_the_fork_lacks_is_left_out() {
        let c = conv("notify-services.yml", false);
        assert_eq!(c.jobs_kept, 0);
        assert!(c.removed.iter().any(|r| r.why.contains("ARTCRAFT_SERVICES_DISPATCH_TOKEN")), "{:?}", c.removed);
    }

    #[test]
    fn a_matrix_runner_is_left_out_with_every_job_that_needs_it() {
        let c = conv("craft-gate.yml", true);
        let gone: Vec<&str> = c.removed.iter().map(|r| r.what.as_str()).collect();
        assert!(gone.contains(&"job `build`"), "{gone:?}");
        assert!(c.removed.iter().any(|r| r.what == "job `result`" && r.why.contains("needs `build`")), "{:?}", c.removed);
        assert!(!c.text.contains("\n  build:\n"), "the job's text is gone too");
    }

    #[test]
    fn an_upstream_if_is_kept_and_combined_with_the_fork_guard() {
        let c = conv("craft-gate.yml", true);
        assert!(
            c.text.contains("if: ${{ ((inputs.select-os != '' && inputs.select-os != '[]') || inputs.test-shards != 0"),
            "{}",
            c.text.lines().filter(|l| l.contains("if:")).collect::<Vec<_>>().join("\n")
        );
        assert!(c.text.contains(") && (github.event_name != 'pull_request'"));
    }

    #[test]
    fn a_shared_call_is_copied_in_and_every_shared_ref_is_pinned() {
        let c = conv("house-rules.yml", false);
        assert_eq!(c.calls, ["house-rules"]);
        assert!(c.text.contains("uses: ./.github/workflows/craft-house-rules.yml"), "{}", c.text);
        let callee = conv("craft-house-rules.yml", true);
        assert!(
            !callee.text.lines().any(|l| l.contains("storytold/craft-common-actions/") && l.contains("@main") && !l.trim_start().starts_with('#')),
            "a branch ref is left:\n{}",
            callee.text
        );
        assert!(callee.text.contains("craft-common-actions/actions/house-rules@0123456789abcdef0123456789abcdef01234567"));
        assert!(callee.text.contains("on:\n  workflow_call:"), "a reusable workflow keeps its trigger");
    }

    #[test]
    fn a_call_into_a_shared_workflow_with_nothing_to_run_is_left_out() {
        let (secrets, commit) = fork_with(&[]);
        let fork = Fork { secrets: &secrets, shared_commit: &commit };
        let c = convert(&fixture("house-rules.yml"), &fork, &|_| None, false).unwrap();
        assert_eq!(c.jobs_kept, 0);
        assert!(c.removed.iter().any(|r| r.why.contains("has no job the own runners can run")), "{:?}", c.removed);
    }

    #[test]
    fn conversion_is_deterministic_and_keeps_upstreams_comments() {
        let a = conv("fuzz.yml", false);
        let b = conv("fuzz.yml", false);
        assert_eq!(a.text, b.text);
        assert_eq!(digest(&a.text), digest(&b.text));
        assert!(a.text.contains("# The token is only used to check out the code"), "upstream's comments stay");
    }

    #[test]
    fn hosted_labels_map_or_say_why_not() {
        assert_eq!(runner_refusal("ubuntu-latest"), None);
        assert_eq!(runner_refusal("ubuntu-22.04"), None);
        assert!(runner_refusal("macos-15").is_some_and(|w| w.contains("macOS")));
        assert!(runner_refusal("windows-latest").is_some_and(|w| w.contains("Windows")));
        assert!(runner_refusal("ubuntu-24.04-arm").is_some_and(|w| w.contains("Arm")));
        assert!(runner_refusal("${{ matrix.os }}").is_some_and(|w| w.contains("expression")));
        assert_eq!(image_for("ubuntu-22.04"), "catthehacker/ubuntu:full-22.04");
        assert_eq!(image_for("ubuntu-latest"), "catthehacker/ubuntu:full-24.04");
    }

    #[test]
    fn a_flow_style_job_map_is_refused_not_guessed() {
        let (secrets, commit) = fork_with(&[]);
        let fork = Fork { secrets: &secrets, shared_commit: &commit };
        let text = "name: X\non: push\njobs:\n  - a\n";
        assert!(convert(text, &fork, &|_| None, false).is_err());
    }

    #[test]
    fn base64_from_the_contents_api_decodes() {
        assert_eq!(decode_base64("aGVs\nbG8=").as_deref(), Some("hello"));
    }
}
