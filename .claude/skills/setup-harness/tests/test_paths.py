#!/usr/bin/env python3
"""v2.6 路径解析测试：安装前确定并记录文档角色/第三方产物落点。

运行：python3 -m unittest tests.test_paths -v
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SKILL = Path(__file__).resolve().parent.parent
ENGINE = SKILL / "engine" / "harness.py"
_ISO = Path(tempfile.mkdtemp(prefix="harness-paths-iso-"))
ENV = dict(os.environ, HARNESS_REGISTRY=str(_ISO / "registry.json"),
           HARNESS_HARVEST_STATE=str(_ISO / "harvest.json"),
           HARNESS_SKILL_DIRS=str(_ISO / "skills"))
(_ISO / "skills").mkdir(parents=True, exist_ok=True)


def run(*args, cwd=None, check=True):
    r = subprocess.run([sys.executable, str(ENGINE), *args], cwd=cwd,
                       capture_output=True, text=True, env=ENV)
    if check and r.returncode != 0:
        raise AssertionError(f"命令失败 {args}\nstdout:\n{r.stdout}\nstderr:\n{r.stderr}")
    return r


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="harness-paths-"))
        self.repo = self.tmp / "repo"
        self.repo.mkdir()
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True)

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def write(self, rel, text):
        p = self.repo / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")
        return p

    def resolve(self, *extra, check=True):
        return run("resolve", "--root", str(self.repo), *extra, check=check)

    def resolve_accept(self, *extra):
        return self.resolve("--accept-proposals", "--write", *extra)

    def plan(self, *extra, check=True):
        out = self.tmp / "plan.json"
        args = list(extra)
        if not any(a == "--entry" or a.startswith("--entry=") for a in args):
            args = ["--entry", "repo", *args]  # 这些用例测路径解析，不测入口方式
        r = run("plan", "--root", str(self.repo), "--out", str(out),
                "--pack-choice", "all=skip", *args, check=check)
        return r, (json.loads(out.read_text(encoding="utf-8")) if out.exists() else None)

    def apply(self, check=True):
        return run("apply", "--plan", str(self.tmp / "plan.json"), check=check)

    def install(self):
        self.resolve_accept()
        self.plan()
        self.apply()

    def paths(self):
        return json.loads((self.repo / ".harness/paths.json").read_text(encoding="utf-8"))


class TestPaths(Base):
    # spec: J-paths-01
    def test_unaccepted_proposals_not_written(self):
        r = self.resolve("--json", check=False)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        doc = json.loads(r.stdout)
        self.assertTrue(doc["proposals"], doc)
        self.assertIn("repo-rules", doc["pending"])
        self.assertFalse((self.repo / ".harness/paths.json").exists())
        r = self.resolve("--json", "--write", check=False)
        self.assertEqual(r.returncode, 1)
        self.assertFalse((self.repo / ".harness/paths.json").exists())  # 不加 --accept-proposals 仍不落盘
        self.resolve("--accept-proposals")  # 只读确认也不写
        self.assertFalse((self.repo / ".harness/paths.json").exists())

    # spec: J-paths-02
    def test_accept_proposals_then_install(self):
        self.resolve_accept()
        doc = self.paths()
        self.assertTrue(doc["roles"]["repo-rules"]["accepted"])
        self.assertEqual(doc["roles"]["repo-rules"]["source"], "proposal")
        r = self.resolve("--json", check=False)  # 已接受的提议不再拦
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(json.loads(r.stdout)["pending"], [])
        _, p = self.plan("--packs", "testing")
        self.assertFalse(p["errors"], p["errors"])
        self.apply()
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        self.assertEqual(cfg["roles"]["repo-rules"], "docs/repo-rules/")
        self.assertNotIn("research-notes", cfg["roles"])  # config 只放本次用到的角色
        self.assertEqual(run("role", "scratch", "--root", str(self.repo)).stdout.strip(), ".scratch/")
        self.assertEqual(run("validate", "--root", str(self.repo)).returncode, 0)

    # spec: J-paths-03
    def test_manifest_is_authoritative(self):
        self.write("docs/manifest.json", json.dumps({
            "agent_roles": {"repo-rules": "docs/rules/", "scratch": ".tasks/", "state": None},
            "install_paths": {"issue-tracker": "docs/agent/issue-tracker.md"},
            "allowed_roots": ["docs/", ".tasks/"]}, ensure_ascii=False))
        self.resolve_accept()
        doc = self.paths()
        self.assertEqual(doc["roles"]["repo-rules"]["source"], "manifest")
        self.assertIsNone(doc["roles"]["state"]["path"])  # 清单里 null = 不启用
        self.assertEqual(doc["symbols"]["issue-tracker"]["path"], "docs/agent/issue-tracker.md")
        _, p = self.plan()
        self.assertFalse(p["errors"], p["errors"])
        self.apply()
        self.assertTrue((self.repo / "docs/rules/README.md").is_file())
        self.assertTrue((self.repo / ".tasks/.gitignore").is_file())
        for rel in ("docs/requirements.md", "STATE.md", "docs/repo-rules", "docs/traps", ".scratch"):
            self.assertFalse((self.repo / rel).exists(), rel)  # 不新建清单外文档
        t = (self.repo / ".harness/core/rules/情境分流.md").read_text(encoding="utf-8")
        self.assertIn("（本仓未启用：state）", t)
        self.assertNotIn("{role:", t)
        r = run("role", "state", "--root", str(self.repo), check=False)
        self.assertEqual(r.returncode, 3)

    # spec: J-paths-03
    def test_manifest_added_later_disables_unlisted_roles(self):
        self.install()  # 先按提议装过：旧记录里有 frictions 等角色
        self.assertTrue(self.paths()["roles"]["frictions"]["path"])
        self.write("docs/manifest.json", json.dumps({
            "agent_roles": {"repo-rules": "docs/repo-rules/", "scratch": ".scratch/"},
            "allowed_roots": ["docs/", ".scratch/"]}, ensure_ascii=False))
        self.resolve("--write")
        doc = self.paths()
        self.assertEqual(doc["roles"]["repo-rules"]["source"], "manifest")
        for k in ("frictions", "traps", "state"):  # 清单没列出：不再沿用旧记录或仓库结构
            self.assertIsNone(doc["roles"][k]["path"], k)

    # spec: J-paths-04
    def test_non_default_paths_rendered(self):
        self.resolve_accept("--role", "repo-rules=docs/rules/", "--role", "state=docs/status.md",
                            "--role", "scratch=.tasks/")
        self.plan("--entries", "cursor")
        self.apply()
        for rel in ("AGENTS.md", ".cursor/rules/harness.mdc"):  # 入口块的红线摘要也按记录渲染
            t = (self.repo / rel).read_text(encoding="utf-8")
            self.assertNotIn("{role:", t, rel)
            self.assertIn(".tasks/", t, rel)
            self.assertNotIn(".scratch/", t, rel)
        for role, want in (("repo-rules", "docs/rules/"), ("state", "docs/status.md"), ("scratch", ".tasks/")):
            self.assertEqual(run("role", role, "--root", str(self.repo)).stdout.strip(), want)
        self.assertIn("`docs/rules/`", (self.repo / "AGENTS.md").read_text(encoding="utf-8"))
        t = (self.repo / ".harness/core/rules/情境分流.md").read_text(encoding="utf-8")
        self.assertIn("docs/status.md", t)
        self.assertIn(".tasks/", t)
        self.assertIn("docs/rules/", (self.repo / ".harness/core/redlines.md").read_text(encoding="utf-8"))
        self.assertIn("docs/status.md", (self.repo / ".harness/README.md").read_text(encoding="utf-8"))
        for f in (self.repo / ".harness").rglob("*"):
            if not f.is_file() or f.suffix not in (".md", ".json"):
                continue
            text = f.read_text(encoding="utf-8")
            self.assertNotIn("{role:", text, f)
            for gone in ("docs/repo-rules/", "STATE.md", ".scratch/"):
                self.assertNotIn(gone, text, f)  # 被覆盖角色的源码默认路径不许漏进安装件

    # spec: J-paths-05
    def test_cli_record_only_wins_for_private_paths(self):
        self.write("docs/manifest.json", json.dumps({
            "agent_roles": {"repo-rules": "docs/rules/", "state": None},
            "allowed_roots": ["docs/"]}, ensure_ascii=False))
        self.resolve_accept("--role", "state=.personal/state/", "--role", "repo-rules=docs/mine/")
        doc = self.paths()
        self.assertEqual(doc["roles"]["state"]["path"], ".personal/state/")  # 本机私有：记录优先
        self.assertEqual(doc["roles"]["repo-rules"]["path"], "docs/mine/")
        self.resolve("--write")  # 不带 --role 再解析：会入库的角色回到清单
        doc = self.paths()
        self.assertEqual(doc["roles"]["repo-rules"]["path"], "docs/rules/")
        self.assertEqual(doc["roles"]["state"]["path"], ".personal/state/")  # 清单 null 也不关掉本机私有记录

    # spec: J-paths-06
    def test_role_path_rejects_tool_dirs(self):
        for bad in (".git/hooks/state.md", ".github/state.md", ".claude/state.md"):
            r = self.resolve("--role", f"state={bad}", "--accept-proposals", "--write", check=False)
            self.assertNotEqual(r.returncode, 0, bad)
            self.assertTrue("不能写进" in r.stderr or "工具目录" in r.stderr, bad)

    # spec: J-paths-05
    def test_plan_requires_paths_and_acceptance(self):
        out = self.tmp / "plan.json"
        r = run("plan", "--root", str(self.repo), "--out", str(out), "--pack-choice", "all=skip", check=False)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("resolve --root", r.stdout + r.stderr)
        self.assertIn("--accept-proposals", r.stdout + r.stderr)
        self.assertFalse((self.repo / ".harness/paths.json").exists())
        r = run("apply", "--plan", str(out), check=False)
        self.assertNotEqual(r.returncode, 0)
        self.assertFalse((self.repo / ".harness/config.json").exists())
        # 手写一份带未接受提议的记录：plan 报错并指回 resolve
        self.write(".harness/paths.json", json.dumps({
            "schema": 1, "manifest": False, "allowed_roots": ["docs/"], "policy_roots": [],
            "roles": {"repo-rules": {"path": "docs/repo-rules/", "kind": "dir", "source": "proposal"}},
            "symbols": {}}, ensure_ascii=False))
        r, p = self.plan(check=False)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertTrue(any("提议还没接受" in e for e in p["errors"]), p["errors"])
        self.apply(check=False)
        self.assertFalse((self.repo / ".harness/config.json").exists())

    # spec: J-paths-06
    def test_manifest_policy_allowed_roots(self):
        self.write("docs/manifest.json", json.dumps({
            "agent_roles": {"repo-rules": "docs/rules/"},
            "allowed_roots": ["docs/"]}, ensure_ascii=False))
        r = self.resolve("--role", "state=src/status.md", "--accept-proposals", "--write", check=False)
        self.assertEqual(r.returncode, 1)
        self.assertIn("不在本仓文档政策允许的根", r.stderr)
        self.assertFalse((self.repo / ".harness/paths.json").exists())
        self.resolve_accept("--role", "state=docs/status.md")
        self.assertEqual(self.paths()["roles"]["state"]["path"], "docs/status.md")
        # 清单自己指向政策外：同样拒绝
        self.write("docs/manifest.json", json.dumps({
            "agent_roles": {"repo-rules": "src/rules/"}, "allowed_roots": ["docs/"]}, ensure_ascii=False))
        r = self.resolve("--json", check=False)
        self.assertEqual(r.returncode, 1)
        self.assertTrue(any("不在本仓文档政策允许的根" in e for e in json.loads(r.stdout)["errors"]), r.stdout)

    # spec: J-paths-07
    def test_caps_symbols_and_fixed_path_policy(self):
        self.write("docs/manifest.json", json.dumps({
            "agent_roles": {"repo-rules": "docs/rules/", "scratch": ".tasks/"},
            "allowed_roots": ["docs/", ".tasks/"]}, ensure_ascii=False))
        self.resolve_accept()
        out = run("caps", "--root", str(self.repo)).stdout
        self.assertIn("issue-tracker（未定）", out)
        self.assertNotIn("不兼容本仓文档政策", out)  # matt 的 tracker 可配置，不是固定路径
        self.assertNotIn("mattpocock/skills", out)
        self.write(".tasks/issue-tracker.md", "# tracker\n")
        self.resolve("--path", "issue-tracker=.tasks/issue-tracker.md", "--write")
        out = run("caps", "--root", str(self.repo)).stdout
        self.assertIn("mattpocock/skills", out)
        sys.path.insert(0, str(SKILL / "engine"))
        import harness as h
        init, rows = h.init_artifact_status(self.repo, "matt", self.paths())
        self.assertEqual(rows[0]["problem"], None, rows)
        # 真正写死路径、又在政策外：标不兼容
        fake = {"fake": {"init": {"skill": "x", "artifacts": [{
            "key": "tracker", "kind": "file", "fixed_path": ".claude/tracker.md"}]}}}
        with mock.patch.object(h, "caps_sources", return_value=fake):
            _, rows = h.init_artifact_status(self.repo, "fake", {"roles": {}, "symbols": {}})
        self.assertEqual(rows[0]["problem"], "incompatible", rows)
        self.assertIn("不兼容本仓文档政策", rows[0]["label"])

    # spec: J-paths-08
    def test_caps_snapshot_policy_diff(self):
        self.install()
        r = run("caps", "--root", str(self.repo), "--snapshot", "--json")
        self.assertTrue((self.repo / ".harness/third-party-snapshot.json").is_file())
        self.assertEqual(json.loads(r.stdout)["files"] > 0, True)
        self.write("docs/repo-rules/new.md", "# 新规则\n")
        self.write(".scratch/note.md", "草稿\n")
        self.write(".claude/skills/x/SKILL.md", "---\nname: x\n---\n")
        r = run("caps", "--root", str(self.repo), "--policy-diff", "--json", check=False)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        d = json.loads(r.stdout)
        self.assertIn("docs/repo-rules/new.md", d["new"])
        self.assertIn(".scratch/note.md", d["new"])
        self.assertEqual(d["out_of_policy"], [".claude/skills/x/SKILL.md"])
        self.write("docs/repo-rules/README.md",
                   (self.repo / "docs/repo-rules/README.md").read_text(encoding="utf-8") + "\n补充\n")
        d = json.loads(run("caps", "--root", str(self.repo), "--policy-diff", "--json", check=False).stdout)
        self.assertIn("docs/repo-rules/README.md", d["modified"])
        (self.repo / ".claude/skills/x/SKILL.md").unlink()
        r = run("caps", "--root", str(self.repo), "--policy-diff", "--json", check=False)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    # spec: J-paths-09
    def test_from_config_migration(self):
        self.write(".harness/config.json", json.dumps({
            "packs": ["coding"], "roles": {
                "repo-rules": "docs/rules/", "state": "STATUS.md", "scratch": ".work/", "frictions": None}},
            ensure_ascii=False))
        r = self.resolve("--from-config", check=False)
        self.assertEqual(r.returncode, 1)  # 旧配置不够：还有角色要提议
        self.resolve_accept("--from-config")
        doc = self.paths()
        self.assertEqual(doc["roles"]["repo-rules"], {"path": "docs/rules/", "kind": "dir", "source": "config"})
        self.assertEqual(doc["roles"]["state"]["path"], "STATUS.md")
        self.assertEqual(doc["roles"]["scratch"]["path"], ".work/")
        _, p = self.plan("--packs", "coding")
        self.assertFalse(p["errors"], p["errors"])
        self.apply()
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        self.assertEqual(cfg["roles"]["state"], "STATUS.md")
        self.assertTrue((self.repo / "STATUS.md").is_file())
        self.assertTrue((self.repo / ".work/.gitignore").is_file())
        self.assertTrue((self.repo / ".harness/paths.json").is_file())
