# Upstream workflows on the fork's own runners

Status: approved by the hostile review after v4 and the storage-script fixes (2026-11-30); implemented in `xtask/src/fork_workflows.rs`. Not yet done: trigger promotion's automated demotion PR, matrix-runner resolution, and the macOS and Windows runners (each job they would run is listed as left out). v1 (16 defects) and v2 (10 defects) were rejected by the
hostile review; v3 answers each v2 defect in "v3 changes" below.

The owner, 2026-11-30: "we need to keep our workflows as well as any other workflows from the
original repo - the only workflow we discard are those that somehow conflict with any changes we
made", and "find a general solution to convert workflows into a runnable version on our self
hosted runners - verify it with formal gates, test it all out and verify it's working". This
replaces the macOS-only scope of the CLAUDE.md fork rule for upstream workflows; CLAUDE.md,
`release.yml`'s header, `packaging-lint.yml`'s scope comment and `xtask/src/workflows.rs` are updated
with it.

## Problem

Upstream storytold/pdfcraft adds workflows the fork used to delete on every sync. The owner's rule
(2026-11-30): keep the fork's workflows and every upstream workflow; discard only what conflicts with
the fork's own changes. The fork's changes that matter: every job runs on the owner's runners
(`[self-hosted, linux]`, own-runners-guard), and the fork holds only the secret `MACOS_SDKROOT`.

## The general solution: emulate the hosted machine, don't edit the job

A GitHub-hosted job assumes a VM with root, sudo, apt and the runner image's tools. The own runners
have Docker (every runner user is in the `docker` group) and `/dev/kvm`. So a hosted job moves to the
own runners unchanged by running it in a container that **is** the hosted image:

    runs-on: [self-hosted, linux, hosted-image]
    container:
      image: catthehacker/ubuntu:full-24.04   # a public clone of GitHub's ubuntu-24.04 runner image
      options: --user root --device /dev/kvm --cpus 64 --memory 128g --pids-limit 65536

Measured on the runner host (2026-11-30): in `catthehacker/ubuntu:act-24.04` the job is root,
`sudo -n` works, apt 2.8.4 runs, `/dev/kvm` is present. So inline `sudo`, `configure-apt-mirrors`,
`install-apt-packages`, the Nix root installer, the FreeBSD QEMU VM and harden-runner (it sees a
root Linux box) all run as on the hosted machine. Nothing in the job's steps is rewritten.

| Hosted label | Becomes |
|---|---|
| `ubuntu-*`, `ubuntu-latest` | `[self-hosted, linux, hosted-image]` + the matching image (`ubuntu-22.04` -> `full-22.04`, else `full-24.04`) |
| `macos-*` | a self-hosted macOS runner on the owner's Mac (`[self-hosted, macOS, ARM64]`), once registered; until then the job is reported as waiting for that runner |
| `windows-*` | a Windows VM runner under KVM (decision pending with the owner); until then reported as waiting |
| a matrix or input expression | resolved: each matrix entry is mapped by the rows above (`include:` entries too) |

What no machine can supply stays out, with its reason: a job that needs a secret the fork does not
hold (scanned in the job, the caller's `secrets:` block, `secrets: inherit`, and the callee's
`workflow_call.secrets` that are `required`), and a job guarded to `github.repository ==
'storytold/pdfcraft'` (it would only ever skip). Their dependents (`needs`, `needs.X.outputs`,
`workflow_call.outputs`) go with them; the converter fails on any dangling reference.

## Converter: `cargo xtask fork-workflows`

Rust (build tooling is Rust only). Reads with a YAML parser to decide, edits as text so comments
survive, re-parses the result and checks its structure.

1. Reusable calls to `storytold/craft-common-actions/.github/workflows/<x>.yml@<ref>` are inlined
   as `.github/workflows/craft-<x>.yml` (fetched at the ref's resolved commit), and every
   `storytold/craft-common-actions/...@main` composite in them is pinned to that same commit.
2. Runner mapping as in the table; `container:` added to each mapped Linux job (a job that already
   has a `container:` keeps it and gets `options` merged).
3. Removals as above, each reported.
4. Output: the converted files, plus `.github/fork-workflows.toml` listing every upstream workflow
   with kept / waiting-for-runner / dropped and the reason. the report is committed with every sync and is the record of what was kept and why.

## How kept workflows stay green (and quiet)

- **Seen green before triggered.** A converted workflow starts with only `workflow_dispatch`. The
  converter keeps upstream's `push` / `pull_request` / `schedule` triggers only for workflows listed
  as proven in `fork-workflows.toml`, which a workflow gets after a real run of each trigger kind is
  green on the own runners (the dispatch, then a PR on a throwaway branch).
- **Scheduled runs are watched.** The own-runners guard already runs on every completed workflow
  (`workflow_run`); when a converted workflow's run fails it stays green itself, opens or updates one
  issue, and opens the PR that demotes that workflow to dispatch-only at once.
- **The guard's list** gets each kept top-level workflow's `name:` (never the inlined
  `workflow_call` files); a name clashing with a fork workflow's is refused.

## Sync

The sync no longer deletes upstream workflows: on a conflict in one it takes upstream's file, then
runs `cargo xtask fork-workflows`, which regenerates every converted file from upstream's (a
converted file is never three-way merged). `the_sync_keeps_every_one_of_the_forks_workflows` and
`each_check_runs_once_where_it_belongs` in `xtask/src/workflows.rs` change with it: generated files
are listed in `fork-workflows.toml`, not in `FORK_WORKFLOWS`. CLAUDE.md's macOS-only fork rule is
rewritten with the owner's new rule (2026-11-30).

## Gates

- Unit tests on upstream's real workflow files (copied from upstream, never invented): runner
  mapping, matrix resolution, container insertion, secret and repo-guard removal with the cascade
  across caller and callee, dangling-reference refusal, inlining and SHA pinning, idempotence,
  comments kept, flow-style and multi-line `runs-on`. Each shown failing with its rule reverted.
- actionlint over every generated file; the own-runners guard on the PR.
- Real runs: every kept workflow dispatched on the PR branch and green on an own runner, read from
  its job log (a skipped job is not green).

## Ladder

Units are upstream workflows (11 today; the 50 and 100 rungs collapse into all of them).
1. `fuzz.yml`: one job, no secrets, no reusable call. Converted, dispatched, green.
2. All 11 converted; each kept one dispatched and green; each other one reported.
3. Gates, reviewer approval, merge; then the first sync after merge regenerates them unchanged.

## v3 changes (answers to the v2 review)

1. **Root-owned files.** Converted jobs run only on a separate runner pool with the extra label
   `hosted-image` and its own work directory (own-runners `enroll` with that label), so the fork's
   own jobs never see a workspace a root container wrote. Each converted job also ends with an
   `if: always()` step that `chown -R`s the workspace and `/github/home` back to the runner's uid.
   Tested by running a converted job and then `ci.yml` on the same runner.
2. **Image.** `catthehacker/ubuntu:full-24.04` (and `full-22.04`), pinned by digest in
   `fork-workflows.toml`; Docker's data-root moves to `/scratch` before the first pull (`/` is 70%
   full). Tool coverage is proven by the real runs, not assumed.
3. **No `--privileged`.** Only `--device /dev/kvm`, with CPU, memory and pid caps. Converted jobs
   carry `if: github.event_name != 'pull_request' || github.event.pull_request.head.repo.full_name
   == github.repository`, and the repo requires approval for outside contributors' runs.
4. **No waiting jobs are emitted.** A job whose runner label has no online runner (checked through
   the runners API at conversion time) is left out with its dependents and listed as
   waiting-for-runner in `fork-workflows.toml`; the next sync after such a runner comes online emits it.
5. **Architecture.** `ubuntu-*-arm` (and any arm64 matrix entry) is waiting-for-runner; only x86_64
   is mapped to the x86_64 image. Fixture included.
6. **Action types.** The ladder's real runs cover a JavaScript action, a composite, a Docker action
   and harden-runner inside the container; any that misbehaves is recorded with its fix or the job is
   listed as not convertible with the evidence.
7. **Proof.** A workflow's proof in `fork-workflows.toml` is the sha256 of its converted file plus
   the URL of the green run per trigger kind; a changed hash drops the proof, and its triggers go back
   to `workflow_dispatch` only. `schedule` is promoted only after a green dispatch on `main`;
   path-filtered triggers after a PR that touches those paths. A failed scheduled run is demoted at
   once by an automated PR the guard opens.
8. **The guard stays green.** On a failed converted run it opens or updates one issue and the demotion
   PR; it never fails itself.
9. **Every branch ref is pinned.** Every `uses: ...@<branch>` in every generated file is rewritten to
   the resolved commit; a test refuses any generated file with a branch ref left.
10. **Owner rule on record.** Quoted above and in the commit, with every place that stated the old
    scope updated in the same change.

## v4 changes (answers to the v3 review)

1. **Label.** The converter emits `runs-on: [self-hosted, linux, hosted-image]` (body corrected), and
   `every_job_asks_for_the_own_runners_by_role_never_by_machine` in `xtask/src/workflows.rs` accepts
   that set, for generated files only.
2. **actionlint.** `hosted-image` is added to the actionlint config's `self-hosted-runner.labels` and
   to `actionlint_knows_every_role_label_a_job_asks_for` in the same change.
3. **Docker data-root.** On the host whose `/` is small (one runner's `/scratch` is its `/`, 2.3 TB free:
   nothing to move there), the owner runs `sudo bash move-docker-storage.sh` (kept outside the
   repo with the runner setup). It backs up both files, merges `data-root` into the existing
   `daemon.json` with jq (keeping `containerd-snapshotter` and any `default-ulimits`), sets
   containerd's `root` to the scratch disk (with the snapshotter on, image layers live there),
   copies both existing stores, and restarts. Rung 1 starts only once, after the first image pull,
   `df /` has not grown by the image's size and `du -sh` of the new containerd root shows it.
4. **Guard.** "How kept workflows stay green" follows v3 change 8: the guard opens or updates one
   issue and the demotion PR at once, and stays green.
5. **Runner check.** Decided on *registered* runners with the label, not online ones.
6. **`if:`.** An upstream job's `if:` is kept and combined: `(<upstream>) && (<fork guard>)`, with a
   fixture for a job that already has one.
7. **chown.** Also run in the `hosted-image` pool's `ACTIONS_RUNNER_HOOK_JOB_STARTED` hook.
