#!/usr/bin/env python3
"""
VASN Unified Lockstep Versioning & Release Tooling (`scripts/release.py`)

Zero-dependency Python 3 CLI that enforces lockstep SemVer across the entire
monorepo (Cargo workspace + Tauri desktop manifests + CHANGELOG.md) and guards
against accidental or unapproved releases.

Subcommands:
  check [--expect-tag vX.Y.Z]      Validate all 4 manifests, frontend hygiene, and CHANGELOG.md.
  prepare <X.Y.Z|patch|minor|major> Cut [Unreleased] into a new version locally (NO commit/tag/push).
  publish [--confirm]               Create annotated tag vX.Y.Z and push (dry-run without --confirm).
  notes <X.Y.Z>                     Extract exact Markdown release notes for version X.Y.Z.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

ROOT_CARGO = ROOT / "Cargo.toml"
DESKTOP_CARGO = ROOT / "vasn-desktop" / "src-tauri" / "Cargo.toml"
DESKTOP_PKG_JSON = ROOT / "vasn-desktop" / "package.json"
DESKTOP_PKG_LOCK = ROOT / "vasn-desktop" / "package-lock.json"
DESKTOP_TAURI_CONF = ROOT / "vasn-desktop" / "src-tauri" / "tauri.conf.json"
CHANGELOG_MD = ROOT / "CHANGELOG.md"
DESKTOP_SRC_DIR = ROOT / "vasn-desktop" / "src"

SEMVER_RE = re.compile(
    r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$"
)


def fail(msg: str) -> None:
    print(f"[release.py] ERROR: {msg}", file=sys.stderr)
    sys.exit(1)


def run_cmd(cmd: list[str], capture: bool = False, check: bool = True) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        cmd,
        cwd=ROOT,
        text=True,
        capture_output=capture,
        check=check,
    )


def validate_semver(ver: str) -> tuple[int, int, int, str | None]:
    m = SEMVER_RE.match(ver)
    if not m:
        fail(f"invalid SemVer '{ver}' (expected X.Y.Z or X.Y.Z-prerelease)")
    return int(m.group(1)), int(m.group(2)), int(m.group(3)), m.group(4)


def read_toml_section_version(path: Path, section: str) -> str:
    text = path.read_text(encoding="utf-8")
    in_section = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            in_section = stripped == f"[{section}]"
            continue
        if in_section:
            m = re.match(r'^version\s*=\s*"([^"]+)"', stripped)
            if m:
                return m.group(1)
    fail(f"could not find `version = \"...\"` in [{section}] of {path.relative_to(ROOT)}")
    raise AssertionError("unreachable")


def write_toml_section_version(path: Path, section: str, new_ver: str) -> None:
    lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
    in_section = False
    replaced = False
    out: list[str] = []
    for line in lines:
        stripped = line.strip()
        if stripped.startswith("["):
            in_section = stripped == f"[{section}]"
        elif in_section and not replaced:
            m = re.match(r'^(\s*version\s*=\s*")([^"]+)(".*)$', line.rstrip("\r\n"))
            if m:
                eol = "\r\n" if line.endswith("\r\n") else "\n"
                line = f"{m.group(1)}{new_ver}{m.group(3)}{eol}"
                replaced = True
        out.append(line)
    if not replaced:
        fail(f"failed to update [{section}].version in {path.relative_to(ROOT)}")
    path.write_text("".join(out), encoding="utf-8")


def read_json_version(path: Path) -> str:
    data = json.loads(path.read_text(encoding="utf-8"))
    ver = data.get("version")
    if not isinstance(ver, str) or not ver:
        fail(f"missing string `version` in {path.relative_to(ROOT)}")
    return ver


def write_json_version(path: Path, new_ver: str) -> None:
    text = path.read_text(encoding="utf-8")
    new_text, count = re.subn(
        r'("version"\s*:\s*")([^"]+)(")',
        rf'\g<1>{new_ver}\g<3>',
        text,
        count=1,
    )
    if count != 1:
        fail(f"failed to update top-level `version` in {path.relative_to(ROOT)}")
    path.write_text(new_text, encoding="utf-8")


def read_all_manifest_versions() -> dict[str, str]:
    return {
        "Cargo.toml [workspace.package]": read_toml_section_version(ROOT_CARGO, "workspace.package"),
        "vasn-desktop/src-tauri/Cargo.toml [package]": read_toml_section_version(DESKTOP_CARGO, "package"),
        "vasn-desktop/package.json": read_json_version(DESKTOP_PKG_JSON),
        "vasn-desktop/src-tauri/tauri.conf.json": read_json_version(DESKTOP_TAURI_CONF),
    }


def check_frontend_no_hardcoded_version() -> None:
    bad_patterns = [
        re.compile(r"VASN Studio v\d+\.\d+\.\d+"),
        re.compile(r'version:\s*"\d+\.\d+\.\d+"'),
    ]
    for path in sorted(DESKTOP_SRC_DIR.rglob("*")):
        if not path.is_file() or path.suffix not in {".ts", ".tsx"}:
            continue
        if path.name.endswith(".test.ts") or path.name.endswith(".test.tsx"):
            continue
        content = path.read_text(encoding="utf-8")
        for idx, line in enumerate(content.splitlines(), start=1):
            for pat in bad_patterns:
                if pat.search(line):
                    fail(
                        f"hardcoded version literal detected at {path.relative_to(ROOT)}:{idx}: {line.strip()} "
                        "(use __APP_VERSION__ instead)"
                    )


def extract_changelog_section(changelog_text: str, heading_key: str) -> str | None:
    """Extract Markdown body under `## [<heading_key>]...` up to the next `## [` heading or EOF."""
    pattern = re.compile(
        rf"^## \[{re.escape(heading_key)}\][^\n]*\n(.*?)(?=^## \[|\Z)",
        flags=re.MULTILINE | re.DOTALL,
    )
    m = pattern.search(changelog_text)
    if not m:
        return None
    return m.group(1).strip()


def cmd_check(args: argparse.Namespace) -> None:
    versions = read_all_manifest_versions()
    unique = set(versions.values())
    if len(unique) != 1:
        details = "\n".join(f"  - {k}: {v}" for k, v in versions.items())
        fail(f"manifest versions are out of sync:\n{details}\nUse `python3 scripts/release.py prepare <ver>` to sync.")

    version = next(iter(unique))
    validate_semver(version)
    check_frontend_no_hardcoded_version()

    if not CHANGELOG_MD.exists():
        fail("CHANGELOG.md is missing at repository root")
    changelog = CHANGELOG_MD.read_text(encoding="utf-8")

    unreleased = extract_changelog_section(changelog, "Unreleased")
    if unreleased is None:
        fail("CHANGELOG.md must contain an `## [Unreleased]` heading")

    current_notes = extract_changelog_section(changelog, version)
    if current_notes is None or not current_notes.strip():
        fail(f"CHANGELOG.md must contain a non-empty `## [{version}]` section")

    if args.expect_tag:
        expected_tag = f"v{version}"
        if args.expect_tag != expected_tag:
            fail(
                f"git tag '{args.expect_tag}' does not match manifest version '{version}' "
                f"(expected '{expected_tag}')"
            )

    print(f"[release.py] OK — lockstep version {version} verified across all 4 manifests, frontend, and CHANGELOG.md.")


def cmd_notes(args: argparse.Namespace) -> None:
    ver = args.version.lstrip("v")
    validate_semver(ver)
    if not CHANGELOG_MD.exists():
        fail("CHANGELOG.md not found")
    changelog = CHANGELOG_MD.read_text(encoding="utf-8")
    body = extract_changelog_section(changelog, ver)
    if not body:
        fail(f"no non-empty section `## [{ver}]` found in CHANGELOG.md")
    print(body)


def resolve_target_version(current: str, spec: str) -> str:
    major, minor, patch, _pre = validate_semver(current)
    if spec == "patch":
        return f"{major}.{minor}.{patch + 1}"
    if spec == "minor":
        return f"{major}.{minor + 1}.0"
    if spec == "major":
        return f"{major + 1}.0.0"
    cleaned = spec.lstrip("v")
    validate_semver(cleaned)
    if cleaned == current:
        fail(f"target version '{cleaned}' is identical to current version '{current}'")
    return cleaned


def ensure_clean_worktree() -> None:
    res = run_cmd(["git", "status", "--porcelain"], capture=True)
    if res.stdout.strip():
        fail(
            "git working tree has uncommitted changes. Commit or stash them before running release commands:\n"
            + res.stdout.strip()
        )


def cut_changelog_unreleased(new_ver: str, release_date: str) -> None:
    text = CHANGELOG_MD.read_text(encoding="utf-8")
    unreleased = extract_changelog_section(text, "Unreleased")
    if unreleased is None:
        fail("CHANGELOG.md is missing `## [Unreleased]` heading")
    if not any(line.strip().startswith("-") for line in unreleased.splitlines()):
        fail(
            "CHANGELOG.md `## [Unreleased]` section has no changelog bullet entries (`- ...`). "
            "Record user-visible changes under [Unreleased] before preparing a release."
        )
    if extract_changelog_section(text, new_ver) is not None:
        fail(f"CHANGELOG.md already contains a section for `## [{new_ver}]`")

    pattern = re.compile(
        r"^(## \[Unreleased\][^\n]*\n)(.*?)(?=^## \[|\Z)",
        flags=re.MULTILINE | re.DOTALL,
    )
    body_clean = unreleased.strip()
    replacement = (
        "\\1\n"
        "<!-- Add upcoming user-visible changes below under Added / Changed / Fixed / Performance -->\n\n"
        f"## [{new_ver}] - {release_date}\n\n"
        f"{body_clean}\n\n"
    )
    new_text, count = pattern.subn(replacement, text, count=1)
    if count != 1:
        fail("failed to rewrite `## [Unreleased]` section in CHANGELOG.md")
    CHANGELOG_MD.write_text(new_text, encoding="utf-8")


def sync_cargo_locks() -> None:
    print("[release.py] Syncing workspace & desktop Cargo.lock files...")
    run_cmd(["cargo", "metadata", "--format-version", "1", "--no-deps"], capture=True)
    run_cmd(
        [
            "cargo",
            "metadata",
            "--manifest-path",
            "vasn-desktop/src-tauri/Cargo.toml",
            "--format-version",
            "1",
            "--no-deps",
        ],
        capture=True,
    )


def sync_package_lock(new_ver: str) -> None:
    if not DESKTOP_PKG_LOCK.exists():
        return
    text = DESKTOP_PKG_LOCK.read_text(encoding="utf-8")
    # Update top-level "version" and packages[""].version (first two occurrences in header)
    new_text, count = re.subn(
        r'("version"\s*:\s*")([^"]+)(")',
        rf'\g<1>{new_ver}\g<3>',
        text,
        count=2,
    )
    if count != 2:
        fail("failed to sync root & workspace version in vasn-desktop/package-lock.json")
    DESKTOP_PKG_LOCK.write_text(new_text, encoding="utf-8")


def cmd_prepare(args: argparse.Namespace) -> None:
    if not args.allow_dirty:
        ensure_clean_worktree()

    versions = read_all_manifest_versions()
    unique = set(versions.values())
    if len(unique) != 1:
        fail("manifests are currently out of sync; resolve before running prepare")
    current = next(iter(unique))
    target = resolve_target_version(current, args.target)
    release_date = args.date or dt.date.today().isoformat()

    cut_changelog_unreleased(target, release_date)
    write_toml_section_version(ROOT_CARGO, "workspace.package", target)
    write_toml_section_version(DESKTOP_CARGO, "package", target)
    write_json_version(DESKTOP_PKG_JSON, target)
    sync_package_lock(target)
    write_json_version(DESKTOP_TAURI_CONF, target)
    sync_cargo_locks()

    print(f"[release.py] Prepared release v{target} locally (from v{current}, date {release_date}).")
    print("[release.py] NO commit, tag, or push was performed.")
    print("[release.py] Next steps:")
    print("  1. Review `git diff` and verify CHANGELOG.md wording")
    print("  2. Run `python3 scripts/release.py check` and full test suites")
    print(f"  3. Commit: `git commit -am \"chore(release): prepare v{target}\"`")
    print("  4. Preview publish: `python3 scripts/release.py publish`")
    print("  5. Publish (only after explicit owner approval): `python3 scripts/release.py publish --confirm`")


def verify_local_full_gate(allow_missing_aarch64: bool = False) -> None:
    gate_script = ROOT / "scripts" / "gate.py"
    if not gate_script.exists():
        fail(f"missing unified gate script: {gate_script}")
    cmd = [sys.executable, str(gate_script), "full"]
    if allow_missing_aarch64:
        cmd.append("--allow-missing-aarch64")
    print(f"[release.py] Running mandatory full release gate: {' '.join(cmd)}")
    res = run_cmd(cmd, check=False)
    if res.returncode != 0:
        fail(
            f"full release gate failed (rc={res.returncode}). "
            "Fix all workspace, vasn-desktop, aarch64, and tshark failures before publishing."
        )


def verify_remote_ci_green(full_sha: str) -> None:
    print(f"[release.py] Checking GitHub Actions `ci.yml` status for commit {full_sha[:12]}...")
    res = subprocess.run(
        [
            "gh",
            "run",
            "list",
            "--commit",
            full_sha,
            "--workflow",
            "ci.yml",
            "--json",
            "databaseId,status,conclusion,url",
            "--limit",
            "5",
        ],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=False,
    )
    if res.returncode != 0:
        fail(
            "failed to query GitHub Actions CI status via `gh`:\n"
            f"{(res.stderr or res.stdout).strip()}\n"
            "(Push HEAD to GitHub and wait for CI green, or pass `--skip-remote-ci` only for offline testing.)"
        )
    try:
        runs = json.loads(res.stdout or "[]")
    except json.JSONDecodeError as exc:
        fail(f"could not parse `gh run list` JSON output: {exc}")
    if not runs:
        fail(
            f"no GitHub Actions `ci.yml` run found for HEAD commit {full_sha[:12]}. "
            "Push main and wait for CI to pass before publishing a release tag."
        )
    if any(r.get("status") == "completed" and r.get("conclusion") == "success" for r in runs):
        print(f"[release.py] Remote CI verified green for {full_sha[:12]}.")
        return
    latest = runs[0]
    fail(
        f"GitHub Actions `ci.yml` is NOT green for HEAD {full_sha[:12]} "
        f"(status={latest.get('status')}, conclusion={latest.get('conclusion')}, url={latest.get('url')}). "
        "Fix CI before publishing."
    )


def cmd_publish(args: argparse.Namespace) -> None:
    ensure_clean_worktree()
    versions = read_all_manifest_versions()
    unique = set(versions.values())
    if len(unique) != 1:
        fail("manifest versions are out of sync; run `release.py check`")
    version = next(iter(unique))
    tag = f"v{version}"

    # Run full manifest/tag check, mandatory full build+test+desktop+conformance gate,
    # and remote CI verification so broken commits can never be tagged or published.
    check_ns = argparse.Namespace(expect_tag=tag)
    cmd_check(check_ns)

    branch = run_cmd(["git", "rev-parse", "--abbrev-ref", "HEAD"], capture=True).stdout.strip()
    head_sha = run_cmd(["git", "rev-parse", "--short", "HEAD"], capture=True).stdout.strip()
    full_sha = run_cmd(["git", "rev-parse", "HEAD"], capture=True).stdout.strip()

    local_tags = run_cmd(["git", "tag", "-l", tag], capture=True).stdout.strip()
    if local_tags:
        fail(f"git tag '{tag}' already exists locally")

    remote_tags = run_cmd(
        ["git", "ls-remote", "--tags", args.remote, f"refs/tags/{tag}"],
        capture=True,
    ).stdout.strip()
    if remote_tags:
        fail(f"git tag '{tag}' already exists on remote '{args.remote}'")

    verify_local_full_gate(allow_missing_aarch64=args.allow_missing_aarch64)
    if not args.skip_remote_ci:
        verify_remote_ci_green(full_sha)

    notes = extract_changelog_section(CHANGELOG_MD.read_text(encoding="utf-8"), version)
    assert notes is not None

    if not args.confirm:
        print("=" * 72)
        print(f"[release.py] DRY-RUN PUBLISH PREVIEW — {tag}")
        print("=" * 72)
        print(f"Branch : {branch}")
        print(f"Commit : {head_sha}")
        print(f"Remote : {args.remote}")
        print(f"Tag    : {tag}")
        print("-" * 72)
        print(notes)
        print("-" * 72)
        print("Re-run with `--confirm` ONLY after explicit repository owner approval:")
        print(f"  python3 scripts/release.py publish --confirm --remote {args.remote}")
        return

    tag_message = f"Release {tag}\n\n{notes}\n"
    run_cmd(["git", "tag", "-a", tag, "-m", tag_message])
    run_cmd(["git", "push", args.remote, branch])
    run_cmd(["git", "push", args.remote, tag])
    print(f"[release.py] Published {tag} ({head_sha}) to {args.remote} — GitHub Actions release workflow triggered.")


def main() -> None:
    parser = argparse.ArgumentParser(
        description="VASN unified lockstep version & release manager",
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_check = sub.add_parser("check", help="Verify lockstep versions, frontend hygiene, and CHANGELOG.md")
    p_check.add_argument("--expect-tag", help="Optional git tag (e.g. v0.2.0) to match against manifests")
    p_check.set_defaults(func=cmd_check)

    p_notes = sub.add_parser("notes", help="Extract release notes Markdown for a version")
    p_notes.add_argument("version", help="Version string (e.g. 0.2.0 or v0.2.0)")
    p_notes.set_defaults(func=cmd_notes)

    p_prep = sub.add_parser("prepare", help="Prepare next release locally (no commit/tag/push)")
    p_prep.add_argument("target", help="Target SemVer (X.Y.Z) or bump keyword: patch | minor | major")
    p_prep.add_argument("--date", help="Override ISO release date (YYYY-MM-DD)")
    p_prep.add_argument("--allow-dirty", action="store_true", help="Allow running with uncommitted changes")
    p_prep.set_defaults(func=cmd_prepare)

    p_pub = sub.add_parser("publish", help="Create annotated tag vX.Y.Z and push (dry-run without --confirm)")
    p_pub.add_argument("--confirm", action="store_true", help="Actually create tag and push to remote")
    p_pub.add_argument("--remote", default="origin", help="Git remote name (default: origin)")
    p_pub.add_argument(
        "--skip-remote-ci",
        action="store_true",
        help="Skip querying remote GitHub Actions CI status (offline / non-GitHub remotes only).",
    )
    p_pub.add_argument(
        "--allow-missing-aarch64",
        action="store_true",
        help="Forward --allow-missing-aarch64 to scripts/gate.py full on non-Linux hosts.",
    )
    p_pub.set_defaults(func=cmd_publish)

    args = parser.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
