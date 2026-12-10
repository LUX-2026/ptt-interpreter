#!/usr/bin/env python3
"""Fail when commits in a range are not authored by the team's GitHub identity.

GitHub counts a commit on the Contributors graph by its author email, not by who pushed it. A git
identity that falls back to a company address, an example address or an empty one quietly adds a
second account to that graph, and it is found days later as "who is that?".

The allow list is exact: name and email together. Widening it means editing this file.

Usage: python3 -I scripts/check-commit-identity.py --base <rev> [--head <rev>]
       python3 -I scripts/check-commit-identity.py --selftest

  --base   oldest commit to leave out, e.g. a pull request's base sha, or origin/main
  --head   newest commit to include, default HEAD
  --selftest  build throwaway repositories and prove both directions; needs no history

Exit code: 0 all commits match; 1 one or more do not; 2 usage error.
"""
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ALLOWED_AUTHORS = {
    ("Lux2026", "294643103qq@gmail.com"),
    ("Lux2026", "lux2026@users.noreply.github.com"),
}
# A commit picked up through GitHub (a web edit, an API-created commit) records GitHub as the
# committer; only the author decides which account it counts for, so GitHub is allowed as a
# committer and never as an author.
ALLOWED_COMMITTERS = ALLOWED_AUTHORS | {("GitHub", "noreply@github.com")}

RECORD_SEP = "%x00"
LOG_FORMAT = RECORD_SEP.join(["%H", "%an", "%ae", "%cn", "%ce"])


def git(args, cwd=None, env=None):
    result = subprocess.run(
        ["git"] + args, cwd=cwd, capture_output=True, text=True, check=False, env=env
    )
    if result.returncode != 0:
        raise RuntimeError("git " + " ".join(args) + ": " + (result.stderr.strip() or "failed"))
    return result.stdout


def identity_failures(base, head, cwd=None, env=None):
    try:
        out = git(["log", "--format=" + LOG_FORMAT, base + ".." + head], cwd=cwd, env=env)
    except RuntimeError as exc:
        return [f"cannot read the commits in {base}..{head}: {exc}"]
    failures = []
    for line in out.splitlines():
        if not line.strip():
            continue
        sha, author_name, author_email, committer_name, committer_email = line.split("\x00")
        if (author_name, author_email) not in ALLOWED_AUTHORS:
            failures.append(
                f"{sha[:12]} was authored by {author_name} <{author_email or 'empty email'}>, "
                "which is not on the allow list"
            )
        elif (committer_name, committer_email) not in ALLOWED_COMMITTERS:
            failures.append(
                f"{sha[:12]} was committed by {committer_name} <{committer_email or 'empty email'}>, "
                "which is not on the allow list"
            )
    return failures


def usage():
    print(
        "Usage: python3 -I scripts/check-commit-identity.py --base <rev> [--head <rev>] [--selftest]",
        file=sys.stderr,
    )
    return 2


def selftest():
    """Commit as several bad identities and one good one; only the good one may pass."""
    failures = []
    good = {
        "GIT_AUTHOR_NAME": "Lux2026",
        "GIT_AUTHOR_EMAIL": "294643103qq@gmail.com",
        "GIT_COMMITTER_NAME": "Lux2026",
        "GIT_COMMITTER_EMAIL": "294643103qq@gmail.com",
    }
    bad_cases = [
        ("company email", {"GIT_AUTHOR_EMAIL": "lishi.xiao@talkdesk.com",
                           "GIT_COMMITTER_EMAIL": "lishi.xiao@talkdesk.com"}),
        ("example.invalid email", {"GIT_AUTHOR_EMAIL": "lux.xiao@example.invalid",
                                   "GIT_COMMITTER_EMAIL": "lux.xiao@example.invalid"}),
        ("empty email", {"GIT_AUTHOR_EMAIL": "", "GIT_COMMITTER_EMAIL": ""}),
        ("wrong name", {"GIT_AUTHOR_NAME": "Someone Else"}),
        ("GitHub as author", {"GIT_AUTHOR_NAME": "GitHub",
                              "GIT_AUTHOR_EMAIL": "noreply@github.com",
                              "GIT_COMMITTER_NAME": "GitHub",
                              "GIT_COMMITTER_EMAIL": "noreply@github.com"}),
    ]
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        # Keep the throwaway repository away from the developer's own git config and identity.
        repo_env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin:/usr/local/bin"),
            "HOME": tmp,
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": str(root / "no-such-gitconfig"),
            "GIT_TERMINAL_PROMPT": "0",
        }
        try:
            git(["init", "-q", "-b", "main"], cwd=tmp, env=repo_env)
            git(["-c", "user.name=x", "-c", "user.email=x@x",
                 "commit", "-q", "--allow-empty", "--no-verify", "-m", "base"],
                cwd=tmp, env=repo_env)
            base = git(["rev-parse", "HEAD"], cwd=tmp, env=repo_env).strip()
        except RuntimeError as exc:
            return [f"selftest: cannot build the fixture repository: {exc}"]

        def commit_as(label, overrides):
            env = dict(repo_env, **dict(good, **overrides))
            try:
                git(["-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty",
                     "--no-verify", "-m", label], cwd=tmp, env=env)
            except RuntimeError as exc:
                return f"selftest: cannot create the {label} commit: {exc}"
            return None

        for label, overrides in bad_cases:
            error = commit_as(label, overrides)
            if error:
                failures.append(error)
                continue
            if not identity_failures(base, "HEAD", cwd=tmp, env=repo_env):
                failures.append(f"selftest: the {label} commit was not rejected")
        # The good identity must pass, so a script that rejects everything cannot look green.
        # Range from the last bad commit, or every bad commit above would be reported again.
        try:
            last_bad = git(["rev-parse", "HEAD"], cwd=tmp, env=repo_env).strip()
        except RuntimeError as exc:
            return failures + [f"selftest: cannot read the fixture head: {exc}"]
        error = commit_as("allowed identity", {})
        if error:
            failures.append(error)
        else:
            rejected = identity_failures(last_bad, "HEAD", cwd=tmp, env=repo_env)
            if rejected:
                failures.append("selftest: the allowed identity was rejected: " + "; ".join(rejected))
    return failures


def main(argv):
    base = None
    head = "HEAD"
    want_selftest = False
    i = 0
    while i < len(argv):
        arg = argv[i]
        if arg == "--base" and i + 1 < len(argv):
            base = argv[i + 1]
            i += 2
        elif arg == "--head" and i + 1 < len(argv):
            head = argv[i + 1]
            i += 2
        elif arg == "--selftest":
            want_selftest = True
            i += 1
        else:
            return usage()
    if want_selftest:
        failures = selftest()
        if failures:
            for failure in failures:
                print("FAIL: " + failure, file=sys.stderr)
            return 1
        print("check-commit-identity selftest: OK (five bad identities rejected, the allow list accepted)")
        return 0
    if not base:
        return usage()
    failures = identity_failures(base, head)
    if failures:
        for failure in failures:
            print("FAIL: " + failure, file=sys.stderr)
        print(
            "Commit identity must be Lux2026 <294643103qq@gmail.com> or "
            "Lux2026 <lux2026@users.noreply.github.com> (GitHub <noreply@github.com> is allowed "
            "as committer only, for commits made through the web UI or the API). Set git "
            "config user.name and user.email before committing.",
            file=sys.stderr,
        )
        return 1
    print(f"Commit identity check passed: every author and committer in {base}..{head} is on the allow list")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
