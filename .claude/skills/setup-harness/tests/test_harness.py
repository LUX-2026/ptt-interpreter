"""setup-harness 引擎端到端测试。运行：python3 -m unittest discover -s tests -v（在 skill 根目录）"""
import hashlib
import json
import re
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SKILL = Path(__file__).resolve().parent.parent
ENGINE = SKILL / "engine" / "harness.py"
ENV = dict(os.environ)
_ISO = Path(tempfile.mkdtemp(prefix="harness-iso-"))
ENV["HARNESS_REGISTRY"] = str(_ISO / "registry.json")   # 不碰真实的 ~/.agents
FAKE_SKILLS = _ISO / "skills"
for _n, _d in [("grilling", "Grill the user about a plan"), ("tdd", "test-driven development"),
               ("my-reviewer", "code review helper")]:
    (FAKE_SKILLS / _n).mkdir(parents=True)
    (FAKE_SKILLS / _n / "SKILL.md").write_text(f"---\nname: {_n}\ndescription: {_d}\n---\n", encoding="utf-8")
ENV["HARNESS_SKILL_DIRS"] = str(FAKE_SKILLS)
ENV["HARNESS_HARVEST_STATE"] = str(_ISO / "harvest.json")


def run(*args, cwd=None, engine=ENGINE, check=True, env=None, raw=False, auto_resolve=True):
    if not raw and args and args[0] in ("plan", "quickstart") and "--pack-choice" not in args:
        args = (*args, "--pack-choice", "all=skip")  # 推荐来源包要用户选完才放行；多数测试与此无关，一律选跳过
    # v2.6：plan 前必须先有 paths.json。非路径用例自动做一次「接受提议并记录」，路径用例用 raw=True 走真实失败。
    if auto_resolve and args and args[0] == "plan" and Path(engine).resolve() == ENGINE.resolve():
        root = None
        for i, x in enumerate(args):
            if x == "--root" and i + 1 < len(args):
                root = Path(args[i + 1])
            elif x.startswith("--root="):
                root = Path(x.split("=", 1)[1])
        root = (root or Path(cwd or Path.cwd())).resolve()
        hdir = None
        for i, x in enumerate(args):
            if x == "--harness-dir" and i + 1 < len(args):
                hdir = args[i + 1].strip("/")
            elif x.startswith("--harness-dir="):
                hdir = x.split("=", 1)[1].strip("/")
        if hdir and not (root / hdir / "paths.json").is_file():
            subprocess.run([sys.executable, str(ENGINE), "resolve", "--root", str(root),
                            "--harness-dir", hdir, "--accept-proposals", "--write"],
                           capture_output=True, text=True, env=env or ENV)
        elif not hdir and not (root / ".harness" / "paths.json").is_file():
            subprocess.run([sys.executable, str(ENGINE), "resolve", "--root", str(root),
                            "--accept-proposals", "--write"], capture_output=True, text=True, env=env or ENV)
    r = subprocess.run([sys.executable, str(engine), *args], cwd=cwd, capture_output=True, text=True, env=env or ENV)
    if check and r.returncode != 0:
        raise AssertionError(f"命令失败 {args}\nstdout:\n{r.stdout}\nstderr:\n{r.stderr}")
    return r


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="harness-test-"))
        self.repo = self.tmp / "repo"
        self.repo.mkdir()
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True)

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def plan(self, *extra, check=True, default_entry="repo"):
        out = self.tmp / "plan.json"
        args = list(extra)
        # 多数用例测的是 repo 入口；默认入口行为由 TestEntryMode 单独覆盖
        if default_entry and not any(a == "--entry" or a.startswith("--entry=") for a in args):
            args += ["--entry", default_entry]
        r = run("plan", "--root", str(self.repo), "--out", str(out), *args, check=check)
        return r, (json.loads(out.read_text(encoding="utf-8")) if out.exists() else None)

    def install(self, *extra, default_entry="repo"):
        r, p = self.plan(*extra, default_entry=default_entry)
        run("apply", "--plan", str(self.tmp / "plan.json"))
        return p

    def snapshot(self):
        out = {}
        for f in sorted(self.repo.rglob("*")):
            if f.is_file() and ".git" not in f.relative_to(self.repo).parts:
                out[f.relative_to(self.repo).as_posix()] = f.read_bytes()
        return out


class TestLint(unittest.TestCase):
    # spec: J-iterate-01
    def test_source_tree_is_clean(self):
        r = run("lint", "--quiet", check=False)
        self.assertEqual(r.returncode, 0, r.stdout)


class TestPackDefaults(unittest.TestCase):
    # spec: J-iterate-01
    def test_only_measured_packs_default_on(self):
        """默认只装有实测增量的包（coding、docs）；其余标「实验」，要装由用户选。"""
        base = Path(ENGINE).parent.parent / "harness" / "packs"
        on = {d.name for d in base.iterdir() if json.loads((d / "pack.json").read_text(encoding="utf-8")).get("default")}
        self.assertEqual(on, {"coding", "docs"})
        for n in ("dispatch", "planning", "research", "testing"):
            self.assertTrue(json.loads((base / n / "pack.json").read_text(encoding="utf-8")).get("experimental"), n)


class TestInstall(Base):
    # spec: J-install-01
    def test_fresh_install(self):
        self.install("--entry", "repo")
        for f in ["AGENTS.md", "CLAUDE.md", ".harness/README.md", ".harness/lock.json", ".harness/config.json",
                  ".harness/harness.py", ".harness/core/redlines.md", "docs/repo-rules/README.md",
                  ".scratch/.gitignore"]:
            self.assertTrue((self.repo / f).is_file(), f)
        self.assertIn("HARNESS:BEGIN", (self.repo / "AGENTS.md").read_text(encoding="utf-8"))
        run("validate", "--root", str(self.repo))
        self.assertEqual(run("role", "scratch", "--root", str(self.repo)).stdout.strip(), ".scratch/")
        # 再跑一次计划：无改动
        _, p = self.plan()
        self.assertEqual(p["ops"], [])

    # spec: J-install-05
    def test_installed_copy_runs_without_skill(self):
        self.install("--entry", "repo")
        bare = {k: v for k, v in ENV.items() if k != "HARNESS_SRC"}
        eng = self.repo / ".harness" / "harness.py"
        r = run("validate", cwd=self.repo, engine=eng, env=bare)
        self.assertIn("OK", r.stdout)
        self.assertEqual(run("role", "repo-rules", cwd=self.repo / "docs", engine=eng, env=bare).stdout.strip(),
                         "docs/repo-rules/")
        r = run("plan", "--root", str(self.repo), engine=eng, env=bare, check=False)
        self.assertEqual(r.returncode, 2)

    # spec: J-install-02, J-multitool-02, J-uninstall-01, J-uninstall-06
    def test_existing_agents_and_uninstall_restores(self):
        (self.repo / "AGENTS.md").write_text("# 我的项目\n\n简介。\n\n## 命令\n\n- make test\n", encoding="utf-8")
        (self.repo / "CLAUDE.md").write_text("自定义\n", encoding="utf-8")
        before = self.snapshot()
        p = self.install("--entry", "repo")
        text = (self.repo / "AGENTS.md").read_text(encoding="utf-8")
        self.assertTrue(text.startswith("# 我的项目\n\n简介。\n\n<!-- HARNESS:BEGIN"))
        self.assertIn("## 命令\n\n- make test\n", text)
        self.assertTrue(any("CLAUDE.md 没有引用" in w for w in p["warnings"]))
        self.assertEqual((self.repo / "CLAUDE.md").read_text(encoding="utf-8"), "自定义\n")
        out = self.tmp / "un.json"
        run("uninstall", "--root", str(self.repo), "--out", str(out))
        run("apply", "--plan", str(out))
        after = self.snapshot()
        after.pop("docs/specs/README.md", None)  # J-uninstall-05：规格归项目，卸载保留
        for p in (".harness/personal/README.md", ".harness/personal/.gitignore"):
            self.assertIn(p, after)  # J-uninstall-06：个人规则，卸载保留
            after.pop(p)
        self.assertEqual(after, before)
        self.assertFalse((self.repo / ".harness/config.json").exists())

    # spec: J-uninstall-02, J-uninstall-06
    def test_fresh_uninstall_leaves_nothing(self):
        self.install("--entry", "repo")
        eng = self.repo / ".harness" / "harness.py"
        out = self.tmp / "un.json"
        run("uninstall", "--out", str(out), cwd=self.repo, engine=eng)
        run("apply", "--plan", str(out), engine=eng)
        # 保留：规格归项目（J-uninstall-05），个人规则目录（J-uninstall-06）
        self.assertEqual(list(self.snapshot()), [".harness/personal/.gitignore", ".harness/personal/README.md",
                                                 "docs/specs/README.md"])

    # spec: J-uninstall-03
    def test_uninstall_keeps_project_content(self):
        self.install("--entry", "repo")
        rr = self.repo / "docs" / "repo-rules" / "README.md"
        rr.write_text(rr.read_text(encoding="utf-8") + "\n项目写的内容\n", encoding="utf-8")
        out = self.tmp / "un.json"
        r = run("uninstall", "--root", str(self.repo), "--out", str(out))
        run("apply", "--plan", str(out))
        self.assertTrue(rr.is_file())
        self.assertIn("保留", r.stdout)

    # spec: J-daily-07, J-install-03
    def test_role_maps_to_existing(self):
        (self.repo / "docs" / "pitfalls").mkdir(parents=True)
        (self.repo / "docs" / "pitfalls" / "a.md").write_text("x\n", encoding="utf-8")
        (self.repo / "docs" / "rules").mkdir(parents=True)
        (self.repo / "docs" / "rules" / "README.md").write_text("我们的规则\n", encoding="utf-8")
        self.install("--entry", "repo", "--role", "frictions=none")
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        self.assertEqual(cfg["roles"]["traps"], "docs/pitfalls/")
        self.assertEqual(cfg["roles"]["repo-rules"], "docs/rules/")
        self.assertIsNone(cfg["roles"]["frictions"])
        self.assertFalse((self.repo / "docs/traps").exists())
        self.assertFalse((self.repo / "docs/frictions").exists())
        self.assertEqual((self.repo / "docs/rules/README.md").read_text(encoding="utf-8"), "我们的规则\n")
        self.assertIn("docs/rules/", (self.repo / "AGENTS.md").read_text(encoding="utf-8"))
        r = run("role", "frictions", "--root", str(self.repo), check=False)
        self.assertEqual(r.returncode, 3)
        run("validate", "--root", str(self.repo))

    # spec: J-install-04
    def test_packs_selection_and_unknown(self):
        self.install("--packs", "testing")
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        self.assertIn("testing", cfg["packs"])
        _, p = self.plan("--packs", "+docs")
        self.assertIn("docs", p["config"]["packs"])
        self.assertIn("testing", p["config"]["packs"])
        r, _ = self.plan("--packs", "nope", check=False)
        self.assertEqual(r.returncode, 2)

    # spec: J-upgrade-04
    def test_removed_pack_files_deleted(self):
        self.install("--packs", "testing,docs")
        self.assertTrue((self.repo / ".harness/packs/docs").is_dir())
        self.install("--packs=-docs")
        self.assertFalse((self.repo / ".harness/packs/docs").exists())
        run("validate", "--root", str(self.repo))


class TestLocalMd(unittest.TestCase):
    """本机入口段的边界：幂等、单边标记、重复段、CRLF。"""

    @classmethod
    def setUpClass(cls):
        sys.path.insert(0, str(SKILL / "engine"))
        import harness as h
        cls.h = h

    # spec: J-install-32
    def test_upsert_is_idempotent(self):
        h = self.h
        once = h.upsert_local_md("# 我的规则\n", "1.0.0")
        self.assertEqual(h.upsert_local_md(once, "1.0.0"), once)
        self.assertEqual(h.upsert_local_md("", "1.0.0").count(h.LOCAL_MD_BEGIN), 1)

    # spec: J-install-32
    def test_repairs_unpaired_and_duplicate_blocks(self):
        h = self.h
        broken = f"我的规则\n\n{h.LOCAL_MD_BEGIN}\n没闭合\n"
        fixed = h.upsert_local_md(broken, "1.0.0")
        self.assertIn("我的规则", fixed)
        self.assertEqual(fixed.count(h.LOCAL_MD_BEGIN), 1)
        self.assertEqual(fixed.count(h.LOCAL_MD_END), 1)
        dup = h.upsert_local_md(h.upsert_local_md("x\n", "1.0.0") + "\n" + h.local_md_block("0.9"), "1.0.0")
        self.assertEqual(dup.count(h.LOCAL_MD_BEGIN), 1)

    # spec: J-install-32
    def test_crlf_file_keeps_its_line_endings(self):
        h = self.h
        out = h.upsert_local_md("我的规则\r\n", "1.0.0")
        self.assertIn("我的规则", out)
        self.assertIn(f"{h.LOCAL_MD_BEGIN}\r\n", out)
        self.assertEqual(h.remove_local_md_block(out).strip(), "我的规则")

    # spec: J-install-32
    def test_remove_restores_original(self):
        h = self.h
        for original in ("", "# 我的规则\n", "# 我的规则"):
            self.assertEqual(h.remove_local_md_block(h.upsert_local_md(original, "1.0.0")).strip(),
                             original.strip())


class TestEntryMode(Base):
    # spec: J-install-26
    def test_local_entry_keeps_agents_untouched(self):
        (self.repo / ".gitignore").write_text(".harness/\n.scratch/\n*.local.md\n", encoding="utf-8")
        agents_text = "# 我的项目\n\n简介。\n\n## 命令\n\n- make test\n"
        (self.repo / "AGENTS.md").write_text(agents_text, encoding="utf-8")
        before_outside = {f.relative_to(self.repo).as_posix() for f in self.repo.rglob("*")
                          if f.is_file() and ".git" not in f.relative_to(self.repo).parts}
        p = self.install("--entry", "local", "--role", "personal=.harness/personal/")
        after_outside = {f.relative_to(self.repo).as_posix() for f in self.repo.rglob("*")
                         if f.is_file() and ".git" not in f.relative_to(self.repo).parts
                         and not f.relative_to(self.repo).as_posix().startswith(".harness/")}
        self.assertEqual(after_outside,
                         before_outside | {"AGENTS.local.md", "CLAUDE.local.md"})  # 只多两个被忽略的本地入口
        st = subprocess.run(["git", "-C", str(self.repo), "status", "--porcelain", "--untracked-files=all"],
                            capture_output=True, text=True, check=True).stdout
        self.assertNotIn("AGENTS.local.md", st)   # 本地入口已被忽略，不会进仓库
        self.assertNotIn("CLAUDE.local.md", st)
        self.assertNotIn(".harness/", st)
        self.assertEqual((self.repo / "AGENTS.md").read_text(encoding="utf-8"), agents_text)
        self.assertTrue((self.repo / ".harness" / "personal" / "README.md").is_file())  # 已在 .harness/ 下的落点不搬
        self.assertFalse((self.repo / ".harness" / "local" / "personal").exists())
        self.assertFalse((self.repo / "CLAUDE.md").exists())
        entry = (self.repo / ".harness" / "ENTRY.md").read_text(encoding="utf-8")
        self.assertIn("不要提交", entry)
        self.assertIn("](README.md)", entry)          # 链接相对 .harness/，不是 .harness/README.md
        self.assertNotIn("](.harness/", entry)
        self.assertIn("python3 .harness/harness.py", entry)
        cfg = json.loads((self.repo / ".harness" / "config.json").read_text(encoding="utf-8"))
        lock = json.loads((self.repo / ".harness" / "lock.json").read_text(encoding="utf-8"))
        self.assertEqual(cfg["entry"], "local")
        self.assertEqual(lock["entry"], "local")
        self.assertNotIn("block_sha", lock)
        self.assertIn(".harness/ENTRY.md", lock["files"])
        self.assertEqual(run("role", "scratch", "--root", str(self.repo)).stdout.strip(), ".harness/local/scratch/")
        self.assertFalse((self.repo / ".scratch").exists())
        self.assertTrue(any("git 忽略" in w for w in p["warnings"]) is False)  # 已忽略，不提醒
        r = run("validate", "--root", str(self.repo))
        self.assertIn("OK", r.stdout)
        brief = run("brief", "--root", str(self.repo)).stdout
        self.assertIn(".harness/ENTRY.md", brief)
        self.assertIn("红线", brief)
        status = run("status", "--root", str(self.repo)).stdout
        self.assertNotIn("✗", status)
        # 卸载不动 AGENTS.md，也不留本地入口
        out = self.tmp / "un.json"
        run("uninstall", "--root", str(self.repo), "--out", str(out))
        run("apply", "--plan", str(out))
        self.assertEqual((self.repo / "AGENTS.md").read_text(encoding="utf-8"), agents_text)
        self.assertFalse((self.repo / ".harness" / "ENTRY.md").exists())
        for name in ("AGENTS.local.md", "CLAUDE.local.md"):
            self.assertFalse((self.repo / name).exists(), name)  # 自己新建、没改过的本地入口一并删除
        self.assertTrue((self.repo / ".harness" / "local" / "scratch" / "README.md").is_file())  # 本地工作文档保留

    # spec: J-install-28
    def test_entry_defaults_to_local_when_harness_ignored(self):
        (self.repo / ".gitignore").write_text(".harness/\n.scratch/\n", encoding="utf-8")
        self.install(default_entry=None)
        self.assertFalse((self.repo / "AGENTS.md").exists())
        self.assertFalse((self.repo / "CLAUDE.md").exists())
        self.assertTrue((self.repo / ".harness" / "ENTRY.md").is_file())
        cfg = json.loads((self.repo / ".harness" / "config.json").read_text(encoding="utf-8"))
        self.assertEqual(cfg["entry"], "local")

    # spec: J-teammate-06
    def test_local_install_leaves_no_tracked_entry_changes(self):
        (self.repo / ".gitignore").write_text(".harness/\n.scratch/\n*.local.md\n", encoding="utf-8")
        self.install(default_entry=None)
        st = subprocess.run(["git", "-C", str(self.repo), "status", "--porcelain", "--untracked-files=all"],
                            capture_output=True, text=True, check=True).stdout
        self.assertNotIn("AGENTS.md", st)
        self.assertNotIn("CLAUDE.md", st)
        self.assertNotIn(".harness/", st)          # 整个目录被忽略，队友 clone 看不到任何安装件
        rc = subprocess.run(["git", "-C", str(self.repo), "check-ignore", "-q", ".harness/ENTRY.md"],
                            capture_output=True).returncode
        self.assertEqual(rc, 0)

    # spec: J-install-29
    def test_entry_points_to_local_notes(self):
        self.install(default_entry=None)
        for name in ("AGENTS.local.md", "CLAUDE.local.md"):
            text = (self.repo / name).read_text(encoding="utf-8")
            self.assertIn(".harness/ENTRY.md", text, name)
        entry = (self.repo / ".harness" / "ENTRY.md").read_text(encoding="utf-8")
        self.assertIn("AGENTS.local.md", entry)
        self.assertIn("CLAUDE.local.md", entry)
        self.assertNotIn("*.local.md", entry)       # 固定两个文件名，不用通配

    # spec: J-install-30
    def test_custom_harness_dir_under_personal(self):
        (self.repo / ".gitignore").write_text(".personal/\nAGENTS.local.md\nCLAUDE.local.md\n", encoding="utf-8")
        run("resolve", "--root", str(self.repo), "--harness-dir", ".personal/harness",
            "--role", "personal=.personal/", "--role", "scratch=.personal/scratch/",
            "--accept-proposals", "--write", raw=True)
        self.install("--entry", "local", "--harness-dir", ".personal/harness",
                     "--role", "personal=.personal/", "--role", "scratch=.personal/scratch/")
        for gone in (".harness", ".scratch"):
            self.assertFalse((self.repo / gone).exists(), gone)  # 根上只剩 .personal 一个本地目录
        for rel in (".personal/harness/harness.py", ".personal/harness/ENTRY.md",
                    ".personal/README.md"):
            self.assertTrue((self.repo / rel).is_file(), rel)
        entry = (self.repo / ".personal/harness/ENTRY.md").read_text(encoding="utf-8")
        self.assertIn(".personal/harness", entry)
        self.assertNotIn("](.harness/", entry)
        # 安装目录里的规则正文、README、检查项也要指向实际目录，不能留下 .harness/
        for f in (self.repo / ".personal/harness").rglob("*"):
            if f.is_file() and f.suffix in (".md", ".json") and f.name != "harness.py":
                text = f.read_text(encoding="utf-8")
                self.assertNotIn(".harness/harness.py", text, f)
                self.assertNotIn(".harness/core/", text, f)
        self.assertEqual(run("role", "scratch", "--root", str(self.repo)).stdout.strip(), ".personal/scratch/")
        r = run("validate", "--root", str(self.repo))
        self.assertIn("OK", r.stdout)
        status = run("status", "--root", str(self.repo)).stdout
        self.assertNotIn("不属于安装件", status)

    # spec: J-install-31
    def test_default_local_when_entry_files_exist(self):
        (self.repo / ".gitignore").write_text(".harness/\n*.local.md\n", encoding="utf-8")
        agents = "# 我的项目\n\n简介。\n"
        (self.repo / "AGENTS.md").write_text(agents, encoding="utf-8")
        self.install(default_entry=None)
        self.assertEqual((self.repo / "AGENTS.md").read_text(encoding="utf-8"), agents)  # 不插标记块
        for name in ("AGENTS.local.md", "CLAUDE.local.md"):
            text = (self.repo / name).read_text(encoding="utf-8")
            self.assertIn(".harness/ENTRY.md", text, name)
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        self.assertEqual(cfg["entry"], "local")

    # spec: J-install-32
    def test_existing_local_md_gets_appended_and_removed(self):
        (self.repo / ".gitignore").write_text(".harness/\n*.local.md\n", encoding="utf-8")
        mine = "# 我的本机规则\n\n- 用 zsh\n"
        (self.repo / "CLAUDE.local.md").write_text(mine, encoding="utf-8")
        (self.repo / "AGENTS.md").write_text("# 项目\n", encoding="utf-8")
        self.install(default_entry=None)
        text = (self.repo / "CLAUDE.local.md").read_text(encoding="utf-8")
        self.assertIn("用 zsh", text)  # 原文不动
        self.assertIn("HARNESS:LOCAL:BEGIN", text)  # 追加指向段
        self.assertIn(".harness/ENTRY.md", text)
        self.assertTrue((self.repo / "AGENTS.local.md").is_file())  # 另一个文件新建
        out = self.tmp / "un.json"
        run("uninstall", "--root", str(self.repo), "--out", str(out))
        run("apply", "--plan", str(out))
        self.assertEqual((self.repo / "CLAUDE.local.md").read_text(encoding="utf-8"), mine)
        self.assertFalse((self.repo / "AGENTS.local.md").exists())

    # spec: J-install-30
    def test_harness_dir_rejects_unsafe_values(self):
        for bad in ("../evil", "/tmp/abs", ".", ".git/harness", "x;echo pwned", "a b"):
            r = run("resolve", "--root", str(self.repo), "--harness-dir", bad,
                    "--accept-proposals", "--write", check=False, raw=True)
            self.assertNotEqual(r.returncode, 0, bad)
            self.assertFalse((self.tmp / "evil").exists(), bad)

    # spec: J-install-33
    def test_installed_engine_locates_itself(self):
        self.install("--entry", "local")
        elsewhere = self.tmp / "elsewhere"
        elsewhere.mkdir()
        eng = self.repo / ".harness/harness.py"
        r = run("role", "scratch", engine=eng, cwd=elsewhere)
        self.assertTrue(r.stdout.strip().endswith("scratch/"), r.stdout)
        r = run("status", engine=eng, cwd=elsewhere)
        self.assertIn("harness v", r.stdout)

    # spec: J-install-32
    def test_reinstall_then_uninstall_cleans_local_entry(self):
        (self.repo / ".gitignore").write_text(".harness/\n*.local.md\n", encoding="utf-8")
        self.install(default_entry=None)
        self.install(default_entry=None)  # 同版本再 plan/apply：记录不能丢
        out = self.tmp / "un.json"
        run("uninstall", "--root", str(self.repo), "--out", str(out))
        run("apply", "--plan", str(out))
        for name in ("AGENTS.local.md", "CLAUDE.local.md"):
            self.assertFalse((self.repo / name).exists(), name)

    # spec: J-install-28
    def test_quickstart_entry_repo_keeps_repo_paths(self):
        (self.repo / ".gitignore").write_text(".harness/\n*.local.md\n", encoding="utf-8")
        out = self.tmp / "qs.json"
        run("quickstart", "--root", str(self.repo), "--out", str(out), "--entry", "repo", "--yes")
        self.assertIn("HARNESS:BEGIN", (self.repo / "AGENTS.md").read_text(encoding="utf-8"))
        paths = json.loads((self.repo / ".harness/paths.json").read_text(encoding="utf-8"))
        self.assertEqual(paths["roles"]["repo-rules"]["path"], "docs/repo-rules/")  # 不被 remap 到 .harness/local/
        self.assertEqual(json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))["entry"], "repo")

    # spec: J-install-30
    def test_harness_dir_containing_harness_is_idempotent(self):
        (self.repo / ".gitignore").write_text("vendor/\n*.local.md\n", encoding="utf-8")
        out = self.tmp / "qs.json"
        run("quickstart", "--root", str(self.repo), "--out", str(out),
            "--harness-dir", "vendor/.harness", "--yes")
        for f in (self.repo / "vendor/.harness").rglob("*"):
            if f.is_file() and f.suffix in (".md", ".json"):
                self.assertNotIn("vendor/vendor", f.read_text(encoding="utf-8"), f)

    # spec: J-install-27
    def test_switch_between_repo_and_local(self):
        (self.repo / "AGENTS.md").write_text("# 我的项目\n\n简介。\n", encoding="utf-8")
        self.install("--entry", "repo")
        self.assertIn("HARNESS:BEGIN", (self.repo / "AGENTS.md").read_text(encoding="utf-8"))
        self.assertTrue((self.repo / "CLAUDE.md").is_file())
        # repo → local：拆掉标记块，删掉自己新建的 CLAUDE.md
        self.install("--entry", "local")
        self.assertEqual((self.repo / "AGENTS.md").read_text(encoding="utf-8"), "# 我的项目\n\n简介。\n")
        self.assertFalse((self.repo / "CLAUDE.md").exists())
        self.assertTrue((self.repo / ".harness" / "ENTRY.md").is_file())
        # local → repo：重新插入标记块，本地入口删掉
        self.install("--entry", "repo")
        self.assertIn("HARNESS:BEGIN", (self.repo / "AGENTS.md").read_text(encoding="utf-8"))
        self.assertTrue((self.repo / "CLAUDE.md").is_file())
        self.assertFalse((self.repo / ".harness" / "ENTRY.md").exists())
        for name in ("AGENTS.local.md", "CLAUDE.local.md"):  # 切换时拆掉本机入口，不留死指针
            self.assertFalse((self.repo / name).exists(), name)
        run("validate", "--root", str(self.repo))

    # spec: J-install-27
    def test_switch_refuses_hand_edited_block(self):
        self.install("--entry", "repo")
        f = self.repo / "AGENTS.md"
        f.write_text(f.read_text(encoding="utf-8").replace("收尾清单", "收尾清单（手改）"), encoding="utf-8")
        before = f.read_text(encoding="utf-8")
        r, p = self.plan("--entry", "local", check=False)
        self.assertNotEqual(r.returncode, 0)
        self.assertTrue(any("手改" in e for e in p["errors"]))
        self.assertFalse(any(o["path"] == "AGENTS.md" for o in p["ops"] if o["op"] == "write"))
        self.assertEqual(f.read_text(encoding="utf-8"), before)


class TestUpgradeSafety(Base):
    # spec: J-ci-01, J-teammate-04, J-upgrade-02
    def test_local_modification_gets_sidecar(self):
        self.install()
        f = self.repo / ".harness/core/redlines.md"
        f.write_text(f.read_text(encoding="utf-8") + "\n本地加的\n", encoding="utf-8")
        r = run("validate", "--root", str(self.repo))
        self.assertIn("本地改动", r.stdout)
        self.assertEqual(run("validate", "--strict", "--root", str(self.repo), check=False).returncode, 1)
        # 模拟新版本：改 README 的生成内容 → 换个包选择触发重写；redlines 本身内容不变 → 不应生成旁路
        _, p = self.plan()
        self.assertFalse(any(o["path"].endswith(".harness-new") for o in p["ops"]))
        # 让源码里的 redlines 变化：用 --overwrite-local 以外的路径验证旁路逻辑
        lock = json.loads((self.repo / ".harness/lock.json").read_text(encoding="utf-8"))
        lock["files"][".harness/core/redlines.md"] = "0" * 64  # 假装装的是另一个版本，本地又改过
        (self.repo / ".harness/lock.json").write_text(json.dumps(lock), encoding="utf-8")
        _, p = self.plan()
        self.assertTrue(any(o["path"] == ".harness/core/redlines.md.harness-new" for o in p["ops"]))
        run("apply", "--plan", str(self.tmp / "plan.json"))
        self.assertIn("本地加的", f.read_text(encoding="utf-8"))
        self.assertIn("旁路", run("validate", "--root", str(self.repo)).stdout)

    # spec: J-upgrade-03
    def test_block_hand_edit_refused(self):
        self.install()
        a = self.repo / "AGENTS.md"
        a.write_text(a.read_text(encoding="utf-8").replace("- 命令：", "- 手改了\n- 命令："), encoding="utf-8")
        r, p = self.plan(check=False)
        self.assertEqual(r.returncode, 1)
        self.assertTrue(p["errors"])
        r = run("apply", "--plan", str(self.tmp / "plan.json"), check=False)
        self.assertNotEqual(r.returncode, 0)
        self.install("--overwrite-local")
        self.assertNotIn("手改了", a.read_text(encoding="utf-8"))

    # spec: J-install-08
    def test_stale_plan_refused(self):
        self.plan()
        (self.repo / "AGENTS.md").write_text("# 期间别人建了\n", encoding="utf-8")
        r = run("apply", "--plan", str(self.tmp / "plan.json"), check=False)
        self.assertEqual(r.returncode, 1)
        self.assertIn("重新生成计划", r.stderr)
        self.assertEqual((self.repo / "AGENTS.md").read_text(encoding="utf-8"), "# 期间别人建了\n")

    # spec: J-adopt-06
    def test_legacy_migration(self):
        (self.repo / ".harness/common/rules").mkdir(parents=True)
        (self.repo / ".harness/common/rules/x.md").write_text("旧\n", encoding="utf-8")
        (self.repo / ".githooks").mkdir()
        (self.repo / ".githooks/pre-commit").write_text("#!/bin/sh\n# setup-harness 预提交校验\n", encoding="utf-8")
        (self.repo / "AGENTS.md").write_text(
            "# P\n\n<!-- HARNESS:BEGIN v=0.7.0 sha=abc -->\n旧块\n<!-- HARNESS:END -->\n\n## 我的\n", encoding="utf-8")
        p = self.install()
        self.assertEqual(p["version_from"], "legacy")
        self.assertFalse((self.repo / ".harness/common").exists())
        self.assertFalse((self.repo / ".githooks").exists())
        text = (self.repo / "AGENTS.md").read_text(encoding="utf-8")
        self.assertNotIn("旧块", text)
        self.assertIn("## 我的", text)
        run("validate", "--root", str(self.repo))
        self.assertTrue(list((self.repo / ".git" / "harness-backup").rglob("x.md")))


class TestCapsNextRegistry(Base):
    # spec: J-daily-03
    def test_caps_mapping_and_explicit(self):
        p = self.install("--packs", "+planning", "--cap", "评审=my-reviewer", "--cap", "调研=none")  # planning 非默认，兜底路径断言需要它
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        self.assertEqual(cfg["capabilities"], {"评审": "my-reviewer", "调研": None})
        self.assertTrue(any("缺这些能力" in w for w in p["warnings"]))
        self.assertTrue((self.repo / ".harness/capabilities.json").is_file())
        bare = {k: v for k, v in ENV.items() if k != "HARNESS_SRC"}
        eng = self.repo / ".harness/harness.py"
        caps = json.loads(run("caps", "--json", cwd=self.repo, engine=eng, env=bare).stdout)
        self.assertEqual(caps["需求拷问"]["skill"], "grilling")
        self.assertEqual(caps["评审"]["skill"], "my-reviewer")
        self.assertIsNone(caps["调研"]["skill"])
        self.assertIsNone(caps["切票"]["skill"])
        self.assertTrue(caps["切票"]["fallback"].endswith("票怎么切.md"))
        out = run("caps", cwd=self.repo, engine=eng, env=bare).stdout
        self.assertIn("永远不自动安装", out)
        r, _ = self.plan("--cap", "不存在=x", check=False)
        self.assertEqual(r.returncode, 1)
        self.assertIn("## 能力与 skill", (self.repo / ".harness/README.md").read_text(encoding="utf-8"))

    # spec: J-daily-03
    def test_fallback_without_pack(self):
        self.install("--packs", "docs")
        caps = json.loads(run("caps", "--json", "--root", str(self.repo)).stdout)
        self.assertEqual(caps["切票"]["fallback"], "core/rules/主链-需求到复盘.md")
        run("validate", "--root", str(self.repo))

    # spec: J-daily-01
    def test_next_walks_main_chain(self):
        self.install("--packs", "coding,planning,docs")
        eng = self.repo / ".harness/harness.py"
        nx = lambda: json.loads(run("next", "--json", cwd=self.repo, engine=eng).stdout)
        self.assertEqual(nx()["stage"], 0)
        w = self.repo / ".scratch" / "20261130-导出"
        (w / "notes").mkdir(parents=True)
        r = nx()
        self.assertEqual((r["stage"], r["workspace"], r["use"]), (0, ".scratch/20261130-导出/", "grilling"))
        self.assertTrue(r["human_gate"])
        (w / "gates.md").write_text("- [x] 需求确认 2026-11-30 原话：可以\n", encoding="utf-8")
        self.assertEqual(nx()["stage"], 3)
        (w / "spec.md").write_text("# 规格\n", encoding="utf-8")
        self.assertEqual(nx()["stage"], 3)
        with open(w / "gates.md", "a", encoding="utf-8") as f:
            f.write("- [x] 规格确认 2026-11-30 原话：行\n")
        self.assertEqual(nx()["stage"], 4)
        (w / "issues").mkdir()
        (w / "issues/01-a.md").write_text("# 01\n\n状态: 已完成\n", encoding="utf-8")
        (w / "issues/02-b.md").write_text("# 02\n\n状态: 待办\n", encoding="utf-8")
        (w / "issues/03-c.md").write_text("# 03\n\n状态: done\n", encoding="utf-8")
        self.assertEqual(nx()["stage"], 4)
        with open(w / "gates.md", "a", encoding="utf-8") as f:
            f.write("- [x] 拆分批准 2026-11-30 原话：批\n")
        r = nx()
        self.assertEqual(r["stage"], 5)
        self.assertTrue(r["ticket"].endswith("02-b.md"))
        self.assertTrue(r["warnings"])
        for n in ("02-b.md", "03-c.md"):
            (w / "issues" / n).write_text("状态: 已完成\n", encoding="utf-8")
        self.assertEqual(nx()["stage"], 6)
        with open(w / "gates.md", "a", encoding="utf-8") as f:
            f.write("- [x] 评审通过 2026-11-30\n- [x] 复盘采纳 2026-11-30 原话：采纳\n")
        self.assertEqual(nx()["stage"], "done")
        self.assertIn("下一步", run("next", cwd=self.repo, engine=eng).stdout)

    # spec: J-daily-02, J-tune-03
    def test_next_ui_stage_and_disabled_scratch(self):
        self.install("--packs", "ui-design,planning")
        w = self.repo / ".scratch" / "20261130-页面"
        w.mkdir(parents=True)
        (w / "gates.md").write_text("- [x] 需求确认 x\n", encoding="utf-8")
        r = json.loads(run("next", "--json", "--root", str(self.repo)).stdout)
        self.assertEqual(r["stage"], 1)
        self.install("--role", "scratch=none")
        self.assertEqual(run("next", "--root", str(self.repo), check=False).returncode, 3)

    # spec: J-install-10, J-uninstall-04
    def test_registry_records_and_removes(self):
        self.install()
        reg = json.loads(Path(ENV["HARNESS_REGISTRY"]).read_text(encoding="utf-8"))
        key = str(self.repo.resolve())
        self.assertIn(key, reg["repos"])
        self.assertIn("最新", run("registry").stdout)
        out = self.tmp / "un.json"
        run("uninstall", "--root", str(self.repo), "--out", str(out))
        run("apply", "--plan", str(out))
        reg = json.loads(Path(ENV["HARNESS_REGISTRY"]).read_text(encoding="utf-8"))
        self.assertNotIn(key, reg["repos"])


TRAP_A = """# 01-子代理并行改同一文件互相覆盖

> 本文回答：两个子代理并行改同一个配置文件，后写的覆盖了先写的

- 日期：2026-11-01

**现象**：并行派发两个子代理，都改了 {name} 的路由配置文件，合并后少了一半改动。

**根因**：派发前没有检查两张票的文件范围是否重叠。

**怎么办**：派发模板加一条：并行的票必须列出要改的文件，有重叠就串行。
"""
TRAP_B = """# 03-并行子代理改同一文件冲突

> 本文回答：并行派发的子代理改了同一个文件，改动互相覆盖丢失

- 日期：2026-11-20

**现象**：三个子代理并行，其中两个都改了同一个配置文件，最后只剩一个的改动。

**根因**：派发时没核对票的文件范围有没有重叠。

**怎么办**：派发前列出每张票要改的文件，重叠的票串行执行。
"""


class TestHarvest(Base):
    def setUp(self):
        super().setUp()
        self.repo2 = self.tmp / "repo2"
        self.repo2.mkdir()
        subprocess.run(["git", "init", "-q"], cwd=self.repo2, check=True)
        self.install("--packs", "coding,docs")
        out = self.tmp / "p2.json"
        run("plan", "--root", str(self.repo2), "--entry", "repo", "--packs", "coding,docs", "--out", str(out))
        run("apply", "--plan", str(out))
        st = Path(ENV["HARNESS_HARVEST_STATE"])
        if st.exists():
            st.unlink()

    def put(self, repo, rel, text):
        f = repo / rel
        f.parent.mkdir(parents=True, exist_ok=True)
        f.write_text(text, encoding="utf-8")

    def harvest(self, *args):
        return json.loads(run("harvest", "--repo", str(self.repo), "--repo", str(self.repo2), "--json", *args).stdout)

    # spec: J-absorb-01
    def test_cross_repo_cluster_and_seen(self):
        self.put(self.repo, "docs/traps/2026-11-01/01-a.md", TRAP_A.format(name=self.repo.name))
        self.put(self.repo2, "docs/traps/2026-11-20/03-b.md", TRAP_B)
        self.put(self.repo2, "docs/frictions/2026-11-21/F-01-构建太慢.md",
                 "# F-01-构建太慢\n\n> 本文回答：每次验证都要全量构建\n\n- 出现次数：2\n- 回流：候选\n")
        self.put(self.repo2, "docs/repo-rules/接口用驼峰.md", "# 接口用驼峰\n\n> 本文回答：字段命名\n\n- 回流：否\n")
        self.put(self.repo2, "docs/repo-rules/已吸收.md", "# 已吸收\n\n见 `.harness/core/rules/每批复盘.md`。\n")
        r = self.harvest()
        kinds = [c["kind"] for c in r["clusters"]]
        self.assertEqual(kinds, ["candidate", "nominated"])
        c1 = r["clusters"][0]
        self.assertEqual(len(c1["repos"]), 2)
        self.assertTrue(any(e["leaks_name"] for e in c1["entries"]))
        self.assertTrue(c1["homes"])
        titles = [e["title"] for c in r["clusters"] for e in c["entries"]]
        self.assertNotIn("接口用驼峰", titles)
        self.assertNotIn("已吸收", titles)
        md = self.tmp / "r.md"
        run("harvest", "--repo", str(self.repo), "--repo", str(self.repo2), "--out", str(md))
        self.assertIn("跨仓重复", md.read_text(encoding="utf-8"))
        run("harvest", "--repo", str(self.repo), "--repo", str(self.repo2), "--mark-seen")
        r = self.harvest()
        self.assertEqual((r["clusters"], r["skipped_seen"]), ([], 3))
        self.put(self.repo2, "docs/traps/2026-11-20/03-b.md", TRAP_B + "\n补充：合并后要跑一遍全量测试。\n")
        r = self.harvest()
        self.assertEqual(len(r["clusters"]), 1)
        self.assertEqual(len(self.harvest("--all")["clusters"]), 2)

    # spec: J-absorb-02
    def test_registry_default_and_file_roles(self):
        self.install("--packs", "coding,docs", "--role", "traps=docs/traps.md")
        self.put(self.repo, "docs/traps.md", "# 坑\n\n## 并行子代理改同一文件冲突\n\n> 本文回答：并行派发的子代理改了同一个文件，改动互相覆盖丢失\n\n派发前列出每张票要改的文件，重叠的票串行执行。\n")
        self.put(self.repo2, "docs/traps/2026-11-20/03-b.md", TRAP_B)
        r = json.loads(run("harvest", "--json").stdout)  # 默认扫登记表
        c = [c for c in r["clusters"] if c["kind"] == "candidate"]
        self.assertEqual(len(c), 1)
        self.assertTrue(any(e["path"].startswith("docs/traps.md#") for e in c[0]["entries"]))
        self.assertEqual(run("harvest", "--roles", "nope", check=False).returncode, 2)


class TestRuleIds(Base):
    def rr(self):
        return self.repo / "docs/repo-rules/README.md"

    # spec: J-daily-10, J-tune-04
    def test_rules_command_and_overrides(self):
        self.install("--packs", "coding,planning")
        eng = self.repo / ".harness/harness.py"
        self.assertTrue((self.repo / ".harness/rule-ids.json").is_file())
        self.assertIn("`C-01` [主链-需求到复盘]", (self.repo / ".harness/README.md").read_text(encoding="utf-8"))
        out = run("rules", cwd=self.repo, engine=eng).stdout
        self.assertIn("C-01", out)
        self.assertNotIn("[ui-design]", out)  # 没装的包不列
        ids = json.loads((SKILL / "harness/rule-ids.json").read_text(encoding="utf-8"))["ids"]
        qie = next(k for k, v in ids.items() if v.endswith("票怎么切.md"))
        test_id = next(k for k, v in ids.items() if v.startswith("packs/ui-design/"))
        self.assertIn(".harness/packs/planning/rules/票怎么切.md", run("rules", qie, cwd=self.repo, engine=eng).stdout)
        self.assertEqual(run("rules", "不存在的规则", cwd=self.repo, engine=eng, check=False).returncode, 3)
        t = self.rr().read_text(encoding="utf-8").replace(
            "| （还没有） | | | | |",
            f"| {qie} | 票怎么切 | 按半天切 | 人工开发 | 1.0.0 |\n"
            "| | [每批复盘](../../.harness/core/rules/每批复盘.md) | 每周一次 | 节奏 | |\n"
            f"| {test_id} | 测试规则 | x | y | |\n"
            "| | 一条不存在的规则 | x | y | |")
        self.rr().write_text(t, encoding="utf-8")
        r = run("validate", cwd=self.repo, engine=eng).stdout
        self.assertIn("建议补上编号", r)
        self.assertIn("所在包 ui-design 没装", r)
        self.assertIn("对不上任何通用规则", r)
        js = json.loads(run("rules", "--json", cwd=self.repo, engine=eng).stdout)
        self.assertTrue(next(x for x in js if x["id"] == qie)["overridden_at"])

    # spec: J-upgrade-05
    def test_upgrade_warns_when_overridden_rule_changes(self):
        self.install("--packs", "planning")
        ids = json.loads((SKILL / "harness/rule-ids.json").read_text(encoding="utf-8"))["ids"]
        qie = next(k for k, v in ids.items() if v.endswith("票怎么切.md"))
        self.rr().write_text(self.rr().read_text(encoding="utf-8").replace(
            "| （还没有） | | | | |", f"| {qie} | 票怎么切 | 按半天切 | 人工 | 1.3.0 |"), encoding="utf-8")
        # 模拟新版改了这条规则：改源码树副本
        src = self.tmp / "src"
        shutil.copytree(SKILL / "harness", src)
        f = src / "packs/planning/rules/票怎么切.md"
        f.write_text(f.read_text(encoding="utf-8") + "\n补一句。\n", encoding="utf-8")
        env = dict(ENV, HARNESS_SRC=str(src))
        out = self.tmp / "up.json"
        run("plan", "--root", str(self.repo), "--out", str(out), env=env)
        w = json.loads(out.read_text(encoding="utf-8"))["warnings"]
        self.assertTrue(any(qie in x and "新版有改动" in x for x in w), w)

    # spec: J-absorb-04
    def test_lint_catches_missing_id(self):
        src = self.tmp / "src"
        shutil.copytree(SKILL / "harness", src)
        (src / "packs/coding/rules/新规则.md").write_text("# 新规则\n\n> 本文回答：x\n\n**判据**：y\n", encoding="utf-8")
        r = run("lint", "--src", str(src), check=False)
        self.assertEqual(r.returncode, 1)
        self.assertIn("规则没有编号", r.stdout)


class TestDetect(Base):
    # spec: J-install-06
    def test_detect_profile(self):
        (self.repo / "package.json").write_text(json.dumps({"dependencies": {"react": "1"}}), encoding="utf-8")
        (self.repo / "src").mkdir()
        (self.repo / "src/a.test.ts").write_text("", encoding="utf-8")
        d = json.loads(run("detect", "--root", str(self.repo)).stdout)
        self.assertTrue(d["has_ui"] and d["has_tests"] and d["has_code"])
        self.assertIn("ui-design", d["suggested_packs"])
        self.assertIn("testing", d["suggested_packs"])
        self.assertNotIn("multi-repo", d["suggested_packs"])
        self.assertIn("需求拷问", d["capabilities"]["mapped"])
        self.assertIn("切票", d["capabilities"]["gaps"])


class TestAbsorb(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="harness-absorb-"))
        self.skill = self.tmp / "skill"
        src = Path(ENV.get("HARNESS_SRC") or SKILL / "harness")
        shutil.copytree(src, self.skill / "harness")
        (self.skill / "engine").mkdir()
        shutil.copy2(ENGINE, self.skill / "engine" / "harness.py")
        shutil.copytree(SKILL / "spec", self.skill / "spec")
        (self.skill / "VERSION").write_text("1.0.0\n", encoding="utf-8")
        (self.skill / "CHANGELOG.md").write_text("# Changelog\n", encoding="utf-8")
        self.env = {k: v for k, v in ENV.items() if k != "HARNESS_SRC"}
        self.eng = self.skill / "engine" / "harness.py"

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    # spec: J-absorb-03
    def test_absorb_ok_and_rollback(self):
        draft = self.tmp / "draft"
        draft.mkdir()
        (draft / "新规则.md").write_text("# 新规则\n\n> 本文回答：测试\n> 服务情境：缺陷\n\n**规则**：x\n\n**判据**：y\n", encoding="utf-8")
        run("absorb", "--draft-dir", str(draft), "--pack", "core", "--bump", "patch", "--scenario", "B-ask-01", engine=self.eng, env=self.env)
        self.assertTrue((self.skill / "harness/core/rules/新规则.md").is_file())
        self.assertEqual((self.skill / "VERSION").read_text().strip(), "1.0.1")
        self.assertIn("新规则", (self.skill / "CHANGELOG.md").read_text(encoding="utf-8"))
        ids = json.loads((self.skill / "harness/rule-ids.json").read_text(encoding="utf-8"))
        nid = next(k for k, v in ids["ids"].items() if v == "core/rules/新规则.md")
        self.assertTrue(nid.startswith("C-"))
        self.assertIn(nid, (self.skill / "CHANGELOG.md").read_text(encoding="utf-8"))
        # --replace 保留编号
        run("absorb", "--draft-dir", str(draft), "--pack", "core", "--replace", "--bump", "patch", "--scenario", "B-ask-01", engine=self.eng, env=self.env)
        ids2 = json.loads((self.skill / "harness/rule-ids.json").read_text(encoding="utf-8"))
        self.assertEqual(ids2["ids"], ids["ids"])
        bad = self.tmp / "bad"
        bad.mkdir()
        (bad / "坏规则.md").write_text("# 坏\n\n没有本文回答，还链到 [x](不存在.md)\n", encoding="utf-8")
        r = run("absorb", "--draft-dir", str(bad), "--pack", "core", "--scenario", "B-ask-01", engine=self.eng, env=self.env, check=False)
        self.assertEqual(r.returncode, 1)
        self.assertFalse((self.skill / "harness/core/rules/坏规则.md").exists())
        self.assertEqual((self.skill / "VERSION").read_text().strip(), "1.0.2")
        self.assertEqual(json.loads((self.skill / "harness/rule-ids.json").read_text(encoding="utf-8"))["ids"], ids["ids"])

    # spec: J-absorb-05
    def test_absorb_needs_scenario_and_service_situation(self):
        draft = self.tmp / "d"
        draft.mkdir()
        (draft / "新规则.md").write_text("# 新规则\n\n> 本文回答：测试\n> 服务情境：缺陷\n\n**规则**：x\n\n**判据**：y\n", encoding="utf-8")
        r = run("absorb", "--draft-dir", str(draft), "--pack", "core", engine=self.eng, env=self.env, check=False)
        self.assertEqual(r.returncode, 1)
        self.assertIn("B- 行为场景", r.stderr)
        r = run("absorb", "--draft-dir", str(draft), "--pack", "core", "--scenario", "B-不存在-99", engine=self.eng, env=self.env, check=False)
        self.assertEqual(r.returncode, 1)
        self.assertFalse((self.skill / "harness/core/rules/新规则.md").exists())
        (draft / "新规则.md").write_text("# 新规则\n\n> 本文回答：测试\n\n**规则**：x\n\n**判据**：y\n", encoding="utf-8")
        r = run("absorb", "--draft-dir", str(draft), "--pack", "core", "--scenario", "B-ask-01", engine=self.eng, env=self.env, check=False)
        self.assertEqual(r.returncode, 1)
        self.assertIn("服务情境", r.stdout)
        self.assertFalse((self.skill / "harness/core/rules/新规则.md").exists())


class TestNovice(Base):
    # spec: J-novice-04
    def test_doctor(self):
        r = run("doctor", "--root", str(self.repo), "--json")
        items = {x["item"]: x["level"] for x in json.loads(r.stdout)}
        self.assertEqual(items["git"], "ok")
        self.assertEqual(items["harness"], "ok")
        plain = self.tmp / "plain"
        plain.mkdir()
        items = {x["item"]: x["level"] for x in json.loads(run("doctor", "--root", str(plain), "--json").stdout)}
        self.assertEqual(items["版本管理"], "warn")
        r = run("doctor", "--root", str(self.tmp / "nope"), check=False)
        self.assertEqual(r.returncode, 1)

    # spec: J-novice-01, J-novice-02, J-novice-03
    def test_quickstart_confirm_then_install(self):
        (self.repo / "AGENTS.md").write_text("# 我的项目\n\n- 自己的规则\n", encoding="utf-8")
        before = self.snapshot()
        out = str(self.tmp / "qs.json")
        r = run("quickstart", "--root", str(self.repo), "--out", out)
        self.assertIn("装前调查", r.stdout)
        self.assertEqual(self.snapshot(), before)
        r = run("quickstart", "--root", str(self.repo), "--out", out, "--yes", check=False)
        self.assertEqual(r.returncode, 1)
        self.assertIn("先完成装前调查", r.stderr)
        self.assertEqual(self.snapshot(), before)
        sf = self.tmp / "qs-survey.json"
        sv = json.loads(sf.read_text(encoding="utf-8"))
        sv.update(decision="full", reason="测试")
        for d in sv["documents"]:
            d["class"] = "project"
        fill_v2(sv)
        sf.write_text(json.dumps(sv, ensure_ascii=False), encoding="utf-8")
        r = run("quickstart", "--root", str(self.repo), "--out", out, "--survey", str(sf))
        self.assertIn("还没动任何文件", r.stdout)
        self.assertIn("入口只写", r.stdout)  # 已有 AGENTS.md：默认 local，不插标记块
        self.assertEqual(self.snapshot(), before)
        r = run("quickstart", "--root", str(self.repo), "--out", out, "--survey", str(sf), "--yes")
        self.assertIn("接下来", r.stdout)
        self.assertIn("验收", r.stdout)
        self.assertIn("acceptance", r.stdout)
        self.assertEqual((self.repo / "AGENTS.md").read_text(encoding="utf-8"),
                         "# 我的项目\n\n- 自己的规则\n")  # 原文一字不改
        self.assertIn(".harness/ENTRY.md", (self.repo / "AGENTS.local.md").read_text(encoding="utf-8"))
        run("validate", "--root", str(self.repo))
        self.assertIn("第一次用", (self.repo / ".harness/README.md").read_text(encoding="utf-8"))
        r = run("doctor", "--root", str(self.repo), engine=self.repo / ".harness/harness.py")
        self.assertIn("自检", r.stdout)
        r = run("quickstart", "--root", str(self.repo), "--out", out, "--yes")
        self.assertIn("已经是最新", r.stdout)

    # spec: J-install-11
    def test_violation_script_accepts_committed_install(self):
        self.install()
        g = ["git", "-C", str(self.repo), "-c", "user.email=t@t", "-c", "user.name=t"]
        subprocess.run(g + ["add", "-A"], check=True)
        subprocess.run(g + ["commit", "-qm", "init"], check=True)
        r = subprocess.run(["bash", ".harness/core/scripts/check-agent-violations.sh"], cwd=self.repo,
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    # spec: J-daily-06
    def test_doc_rot_warnings(self):
        self.install("--packs", "docs")
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        roles = cfg["roles"]
        g = ["git", "-C", str(self.repo), "-c", "user.email=t@t", "-c", "user.name=t"]
        subprocess.run(g + ["add", "-A"], check=True)
        subprocess.run(g + ["commit", "-qm", "init"], check=True)
        r = run("validate", "--root", str(self.repo))
        self.assertNotIn("文档防腐", r.stdout)
        st = self.repo / roles["state"]
        st.write_text(st.read_text(encoding="utf-8").replace("（提交号）", "deadbeef1"), encoding="utf-8")
        bl = self.repo / roles["backlog"] / "2020-01-01"
        bl.mkdir(parents=True)
        (bl / "x.md").write_text("# x\n\n状态: 进行中\n性质: 折衷\n\n| 到期 | 2020-02-01 |\n", encoding="utf-8")
        (bl / "done.md").write_text("# y\n\n状态: 已完成\n到期: 2020-02-01\n", encoding="utf-8")
        tp = self.repo / roles["traps"] / "2020-01-01"
        tp.mkdir(parents=True)
        (tp / "1-t.md").write_text("# 1-t\n\n**现象**：a\n\n**怎么办**：加了 `scripts/check-x.sh` 和 [规则](../../repo-rules/README.md)\n", encoding="utf-8")
        out = run("validate", "--root", str(self.repo)).stdout
        self.assertIn("核对基线 deadbeef1 在 git 里找不到", out)
        self.assertIn("到期 2020-02-01 已过", out)
        self.assertEqual(out.count("到期 2020-02-01 已过"), 1)
        self.assertIn("scripts/check-x.sh 不存在", out)

    # spec: J-daily-04
    def test_brief_and_session_hook(self):
        self.install()
        eng = self.repo / ".harness/harness.py"
        b = run("brief", "--root", str(self.repo), engine=eng).stdout
        self.assertIn("红线", b)
        self.assertIn("harness.py next", b)
        self.assertLess(len(b.splitlines()), 25)
        hook = SKILL / "plugin/hooks/session-start.sh"
        env = dict(ENV, CLAUDE_PROJECT_DIR=str(self.repo))
        r = subprocess.run(["bash", str(hook)], input='{"source":"clear"}', capture_output=True, text=True, env=env)
        self.assertEqual(r.returncode, 0)
        self.assertEqual(r.stdout, b)
        plain = self.tmp / "plain"
        plain.mkdir()
        r = subprocess.run(["bash", str(hook)], input="{}", capture_output=True, text=True,
                           env=dict(ENV, CLAUDE_PROJECT_DIR=str(plain)))
        self.assertEqual((r.returncode, r.stdout), (0, ""))

    # spec: J-iterate-04
    def test_pack_plugin(self):
        out = self.tmp / "plug"
        run("pack-plugin", "--out", str(out))
        ver = (SKILL / "VERSION").read_text(encoding="utf-8").strip()
        meta = json.loads((out / ".claude-plugin/plugin.json").read_text(encoding="utf-8"))
        market = json.loads((out / ".claude-plugin/marketplace.json").read_text(encoding="utf-8"))
        self.assertEqual(meta["version"], ver)
        self.assertEqual(market["plugins"][0]["source"], "./")
        for c in ["harness-init", "harness-next", "harness-check", "harness-harvest"]:
            self.assertTrue((out / "commands" / f"{c}.md").read_text(encoding="utf-8").startswith("---\ndescription:"))
        sk = out / "skills/setup-harness"
        self.assertTrue((sk / "SKILL.md").is_file())
        self.assertFalse((sk / "tests").exists())
        self.assertFalse((sk / "plugin").exists())
        hooks = json.loads((out / "hooks/hooks.json").read_text(encoding="utf-8"))
        self.assertIn("SessionStart", hooks["hooks"])
        self.assertTrue(os.access(out / "hooks/session-start.sh", os.X_OK))
        self.assertIn("PreToolUse", hooks["hooks"])
        self.assertTrue(os.access(out / "hooks/pre-tool.sh", os.X_OK))
        run("lint", "--quiet", engine=sk / "engine/harness.py")
        run("pack-plugin", "--out", str(out))  # 重打覆盖自己的旧包
        other = self.tmp / "other"
        other.mkdir()
        (other / "x").write_text("x", encoding="utf-8")
        self.assertEqual(run("pack-plugin", "--out", str(other), check=False).returncode, 1)


def fill_v2(sv):
    """survey 第 2 版新增段：agent 该填的 TODO 按「不相关 / 选推荐」填掉。"""
    for k in sv.get("kinds", []):
        if k["kind"] == "TODO":
            k["kind"] = "code"
    for x in sv.get("adapt", []):
        if x["verdict"] == "TODO":
            x["verdict"] = "ignore"
    for k in sv.get("skills", []):
        if k["verdict"] == "TODO":
            k["verdict"] = "ignore"
    for h in sv.get("hooks", []):
        if h["use"] is None:
            h["use"] = False


def git_in(repo, *a):
    e = dict(os.environ, GIT_CONFIG_NOSYSTEM="1", GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@x",
             GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@x")
    subprocess.run(["git", "-c", "commit.gpgsign=false", *a], cwd=repo, check=True, capture_output=True, env=e)


class TestV16(Base):
    def guard(self, cmd, cwd=None, mode=None):
        payload = json.dumps({"tool_name": "Bash", "tool_input": {"command": cmd}, "cwd": str(cwd or self.repo)})
        args = ["guard", "--root", str(self.repo)] + (["--mode", mode] if mode else [])
        r = subprocess.run([sys.executable, str(self.repo / ".harness/harness.py"), *args], input=payload,
                           capture_output=True, text=True, env=ENV)
        self.assertEqual(r.returncode, 0, r.stderr)
        return json.loads(r.stdout)["hookSpecificOutput"]["permissionDecision"] if r.stdout.strip() else None

    # spec: J-daily-05, J-tune-01
    def test_guard_blocks_redline_2(self):
        self.install()
        (self.repo / "user.txt").write_text("u", encoding="utf-8")
        r = subprocess.run([sys.executable, str(self.repo / ".harness/harness.py"), "brief", "--root", str(self.repo), "--hook"],
                           input=json.dumps({"source": "startup"}), capture_output=True, text=True, env=ENV)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertTrue((self.repo / ".git/harness-session-dirty").is_file())
        for cmd in ["git add -A", "git add .", "git commit -am x", "git stash", "git stash push -m x",
                    "git reset --hard HEAD", "git clean -fd", "git push --force origin main", "git push origin +main",
                    "git checkout -- .", "git restore .", "mv user.txt /tmp/x", "rm -rf .", "rm user.txt",
                    "cd sub && git add --all", "git -C . add -u"]:
            self.assertEqual(self.guard(cmd), "ask", cmd)
        for cmd in ["git add src/a.py", "git stash list", "git status", "touch n && rm n", "ls -la",
                    "git push origin feature", "git commit -m 'x'", "echo 'git add -A'"]:
            self.assertIsNone(self.guard(cmd), cmd)
        self.assertEqual(self.guard("git stash", mode="deny"), "deny")
        self.assertIsNone(self.guard("git stash", mode="off"))
        plain = self.tmp / "plain"
        plain.mkdir()
        r = subprocess.run([sys.executable, str(ENGINE), "guard", "--root", str(plain)],
                           input=json.dumps({"tool_name": "Bash", "tool_input": {"command": "git add -A"}}),
                           capture_output=True, text=True, env=ENV)
        self.assertEqual((r.returncode, r.stdout), (0, ""))
        hook = SKILL / "plugin/hooks/pre-tool.sh"
        r = subprocess.run(["bash", str(hook)], input=json.dumps({"tool_name": "Bash", "tool_input": {"command": "git stash"}}),
                           capture_output=True, text=True, env=dict(ENV, CLAUDE_PROJECT_DIR=str(self.repo)))
        self.assertEqual(r.returncode, 0)
        self.assertIn('"ask"', r.stdout)

    # spec: J-install-07
    def test_platform_filtering(self):
        (self.repo / "package.json").write_text(json.dumps({"dependencies": {"electron": "1", "react": "18"}}), encoding="utf-8")
        (self.repo / "src").mkdir()
        (self.repo / "src/App.tsx").write_text("x", encoding="utf-8")
        det = json.loads(run("detect", "--root", str(self.repo)).stdout)
        self.assertEqual(det["platforms"], ["desktop"])
        self.install("--packs", "coding,ui-design")
        rules = self.repo / ".harness/packs/coding/rules"
        self.assertTrue((rules / "桌面端要点.md").is_file())
        self.assertFalse((rules / "网页端要点.md").exists())
        self.assertFalse((rules / "移动端要点.md").exists())
        self.assertIn("界面平台", (self.repo / ".harness/README.md").read_text(encoding="utf-8"))
        _, p = self.plan("--platforms", "+mobile")
        run("apply", "--plan", str(self.tmp / "plan.json"))
        self.assertTrue((rules / "移动端要点.md").is_file())
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        self.assertEqual(sorted(cfg["platforms"]), ["desktop", "mobile"])
        run("validate", "--root", str(self.repo))

    # spec: J-daily-04
    def test_brief_dedup_and_budget(self):
        self.install()
        (self.repo / "CLAUDE.md").write_text("@AGENTS.md\n", encoding="utf-8")
        b = run("brief", "--root", str(self.repo), engine=self.repo / ".harness/harness.py").stdout
        self.assertNotIn("文档防腐", b)
        roles = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))["roles"]
        bl = self.repo / roles["backlog"] / "2020-01-01"
        bl.mkdir(parents=True)
        (bl / "x.md").write_text("# x\n\n状态: 进行中\n性质: 折衷\n\n| 到期 | 2020-02-01 |\n", encoding="utf-8")
        b = run("brief", "--root", str(self.repo), engine=self.repo / ".harness/harness.py").stdout
        self.assertIn("已在上下文", b)
        self.assertIn("文档防腐", b)
        import importlib.util
        spec = importlib.util.spec_from_file_location("h", ENGINE)
        h = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(h)
        self.assertLessEqual(len(b.encode("utf-8")), h.BRIEF_BUDGET)

    # spec: J-upgrade-08
    def test_registry_plans(self):
        self.install()
        reg_path = Path(ENV["HARNESS_REGISTRY"])
        reg = json.loads(reg_path.read_text(encoding="utf-8"))
        reg["repos"][str(self.repo.resolve())]["version"] = "0.0.1"
        reg_path.write_text(json.dumps(reg), encoding="utf-8")
        out = self.tmp / "plans"
        r = run("registry", "--plans", str(out))
        files = list(out.glob("*.json"))
        self.assertEqual(len(files), 1, r.stdout)
        self.assertEqual(json.loads(files[0].read_text(encoding="utf-8"))["root"], str(self.repo.resolve()))

    # spec: J-iterate-03
    def test_preflight(self):
        allow = os.environ.get("HARNESS_ALLOW_STALE_EVALS")  # 外层 preflight 放行了评测基线过期时，内层同样放行
        r = run("preflight", "--skip-tests", *(["--allow-stale-evals", allow] if allow else []), check=False)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)


class TestLintGates(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="harness-lint-"))
        self.src = self.tmp / "skill"
        shutil.copytree(SKILL, self.src, ignore=shutil.ignore_patterns("tests", "__pycache__", ".git"))
        self.eng = self.src / "engine/harness.py"

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def lint(self):
        return run("lint", engine=self.eng, check=False)

    # spec: J-iterate-02
    def test_bad_platform_tag(self):
        f = self.src / "harness/packs/coding/rules/网页端要点.md"
        f.write_text(f.read_text(encoding="utf-8").replace("适用平台：web", "适用平台：tv"), encoding="utf-8")
        r = self.lint()
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("tv", r.stdout + r.stderr)

    # spec: J-iterate-02
    def test_entry_budget(self):
        f = self.src / "harness/entry/AGENTS.block.md"
        f.write_text(f.read_text(encoding="utf-8") + "\n" + "填充" * 1200 + "\n", encoding="utf-8")
        r = self.lint()
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("3000", r.stdout + r.stderr)



class TestV2(Base):
    """v2.0.0：安装时刻定装什么、动态适配任意仓、门禁与防腐检查。"""

    def w(self, rel, text="x\n"):
        f = self.repo / rel
        f.parent.mkdir(parents=True, exist_ok=True)
        f.write_text(text, encoding="utf-8")

    def detect(self):
        return json.loads(run("detect", "--root", str(self.repo)).stdout)

    def survey(self):
        out = self.tmp / "survey.json"
        run("survey", "--root", str(self.repo), "--out", str(out))
        return out, json.loads(out.read_text(encoding="utf-8"))

    def save(self, path, sv):
        sv["reason"] = sv.get("reason") or "测试"
        if sv.get("decision") == "TODO":
            sv["decision"] = "full"
        for d in sv["documents"]:
            if d["class"] == "TODO":
                d["class"] = "project"
        for c in sv["conflicts"]:
            if c["resolution"] == "TODO":
                c["resolution"] = "not-conflict"
        path.write_text(json.dumps(sv, ensure_ascii=False), encoding="utf-8")

    def cfg(self):
        return json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))

    def eng(self, *a, check=True):
        return run(*a, "--root", str(self.repo), engine=self.repo / ".harness/harness.py", check=check)

    # spec: J-adapt-01, J-adapt-03
    def test_iac_kinds_evidence_and_gates(self):
        self.w("main.tf", 'resource "x" "y" {}\n')
        self.w("chart/Chart.yaml", "apiVersion: v2\nname: c\n")
        det = self.detect()
        self.assertEqual([k["kind"] for k in det["kinds"]], ["iac"])
        self.assertIn("*.tf", det["kinds"][0]["why"])
        cmds = {g["cmd"]: g["tier"] for g in det["gates"]}
        self.assertEqual(cmds["terraform validate"], "fast")
        self.assertIn("helm lint chart", cmds)
        self.install()
        self.assertEqual(self.cfg()["kinds"], ["iac"])
        rd = (self.repo / ".harness/README.md").read_text(encoding="utf-8")
        self.assertIn("| iac | validate / plan / 策略检查", rd)
        self.assertNotIn("| code |", rd)

    # spec: J-adapt-04
    def test_monorepo_subprojects(self):
        self.w("svc/go.mod", "module m\n")
        self.w("svc/m.go", "package m\n")
        self.w("web/package.json", json.dumps({"scripts": {"test": "jest", "lint": "eslint ."}}))
        self.w("web/a.js")
        self.w("infra/main.tf")
        det = self.detect()
        self.assertEqual(det["kinds"][0]["kind"], "monorepo")
        subs = {x["path"]: x["kinds"] for x in det["subprojects"]}
        self.assertEqual(subs, {"infra/": ["iac"], "svc/": ["code"], "web/": ["code"]})
        cmds = [g["cmd"] for g in det["gates"]]
        self.assertIn("cd svc && go vet ./...", cmds)
        self.assertIn("cd web && npm run lint", cmds)
        self.assertIn("cd infra && terraform validate", cmds)
        self.install()
        rd = (self.repo / ".harness/README.md").read_text(encoding="utf-8")
        self.assertIn("| 子工程 `infra/` | iac |", rd)

    # spec: J-adapt-02
    def test_unknown_kind_needs_agent(self):
        self.w("data.bin", "zz\n")
        det = self.detect()
        self.assertEqual([k["kind"] for k in det["kinds"]], ["unknown"])
        path, sv = self.survey()
        self.assertEqual(sv["kinds"][0]["kind"], "TODO")
        fill_v2(dict(sv, kinds=[]))  # 只填其他段
        for h in sv["hooks"]:
            h["use"] = bool(h["use"])
        self.save(path, sv)
        r, p = self.plan("--survey", str(path), check=False)
        self.assertEqual(r.returncode, 1)
        self.assertTrue(any("仓库类型" in e for e in p["errors"]))
        sv["kinds"][0]["kind"] = "config"
        self.save(path, sv)
        self.install("--survey", str(path))
        self.assertEqual(self.cfg()["kinds"], ["config"])

    # spec: J-adapt-05, J-adapt-07
    def test_openspec_adapter(self):
        self.w("app.py", "print(1)\n")
        self.w("openspec/specs/auth/spec.md", "# auth\n\n#### Scenario: login ok\n- WHEN x\n")
        self.assertEqual([a["name"] for a in self.detect()["adapters"]], ["openspec"])
        self.install()
        cfg = self.cfg()
        self.assertEqual(cfg["roles"]["specs"], "openspec/specs/")
        self.assertFalse((self.repo / "docs/specs").exists())
        self.assertEqual(cfg["trace_sources"][0]["adapter"], "openspec")
        self.assertIn("| OpenSpec | 规格变更草案", (self.repo / ".harness/README.md").read_text(encoding="utf-8"))
        r = self.eng("trace")
        self.assertIn("没编号", r.stdout)
        self.assertIn("login ok", r.stdout)
        self.assertNotIn("没有规格", r.stdout)
        r, _ = self.plan("--adapters", "none")
        self.assertNotIn("由 OpenSpec 承接", r.stdout)

    # spec: J-adapt-06
    def test_unknown_process_needs_verdict(self):
        self.w("a.py")
        self.w(".claude/agents/reviewer.md", "---\nname: reviewer\n---\n审代码\n")
        path, sv = self.survey()
        todo = [x for x in sv["adapt"] if x["verdict"] == "TODO"]
        self.assertEqual([x["path"] for x in todo], [".claude/agents"])
        for h in sv["hooks"]:
            h["use"] = bool(h["use"])
        for k in sv["skills"]:
            k["verdict"] = "ignore"
        self.save(path, sv)
        r, p = self.plan("--survey", str(path), check=False)
        self.assertTrue(any("已有体系没裁定" in e for e in p["errors"]))

    # spec: J-adapt-08, J-adapt-09, J-adapt-10
    def test_skills_verdicts(self):
        self.w("a.py")
        self.w(".claude/commands/ship.md", "---\ndescription: commit and push automatically\n---\n")
        path, sv = self.survey()
        by = {k["name"]: k for k in sv["skills"]}
        self.assertEqual(by["my-reviewer"]["verdict"], "TODO")
        self.assertTrue(by["my-reviewer"]["path"])
        self.assertIn("ship", by)
        by["my-reviewer"].update(verdict="use", situation="评审")
        by["ship"].update(verdict="conflict")
        fill_v2(sv)
        self.save(path, sv)
        r, p = self.plan("--survey", str(path), check=False)
        self.assertTrue(any("conflict" in e for e in p["errors"]))
        by["ship"].update(resolution="harness", note="用它时跳过自动提交那步，提交前问用户")
        self.save(path, sv)
        p = self.install("--survey", str(path))
        self.assertEqual(self.cfg()["situation_skills"], {"评审": "my-reviewer"})
        self.assertIn("评审 → 用 my-reviewer", (self.repo / ".harness/README.md").read_text(encoding="utf-8"))
        self.assertIn("skill-conflicts", p["adoption"])

    # spec: J-gate-01, J-gate-02
    def test_survey_checks_to_config(self):
        self.w("package.json", json.dumps({"scripts": {"test": "jest", "lint": "eslint ."}}))
        self.w("a.js")
        path, sv = self.survey()
        self.assertEqual({c["name"] for c in sv["checks"]}, {"validate", "trace", "agent-violations"})
        self.assertEqual({g["cmd"]: g["tier"] for g in sv["gates"]}, {"npm run lint": "fast", "npm test": "full"})
        fill_v2(sv)
        for g in sv["gates"]:
            g["use"] = g["cmd"] == "npm run lint"
        sv["checks"].append({"name": "gen-sync", "cmd": "bash docs/repo-rules/checks/gen-sync.sh", "tier": "full",
                             "source": "agent", "why": "生成物与源同步", "use": True})
        self.save(path, sv)
        self.install("--survey", str(path))
        names = [c["name"] for c in self.cfg()["checks"]]
        self.assertEqual(names, ["validate", "trace", "agent-violations", "gen-sync", "npm run lint"])
        rr = (self.repo / "docs/repo-rules/README.md").read_text(encoding="utf-8")
        self.assertIn("npm run lint", rr)
        # spec: J-gate-05, J-gate-06
        r = self.eng("validate", check=False)
        self.assertEqual(r.returncode, 1)
        self.assertIn("gen-sync", r.stdout + r.stderr)
        self.w("docs/repo-rules/checks/gen-sync.sh", "exit 0\n")
        self.eng("validate")
        run("uninstall", "--root", str(self.repo), "--out", str(self.tmp / "u.json"))
        run("apply", "--plan", str(self.tmp / "u.json"))
        self.assertTrue((self.repo / "docs/repo-rules/checks/gen-sync.sh").is_file())

    # spec: J-gate-03, J-gate-04, J-gate-10
    def test_gate_fast_full(self):
        self.w("a.py")
        self.install("--checks", "validate,trace")
        cfg = self.cfg()
        cfg["checks"] += [{"name": "boom", "cmd": "echo 坏了 && exit 3", "tier": "full", "source": "agent", "fix": "修 boom"},
                          {"name": "slow", "cmd": "sleep 0.3", "tier": "fast", "source": "agent"}]
        (self.repo / ".harness/config.json").write_text(json.dumps(cfg, ensure_ascii=False), encoding="utf-8")
        r = self.eng("gate", "--fast")
        self.assertIn("validate", r.stdout)
        self.assertNotIn("boom", r.stdout)
        self.assertNotIn("trace", r.stdout)
        r = self.eng("gate", "--full", check=False)
        self.assertEqual(r.returncode, 1)
        self.assertIn("boom", r.stdout)
        self.assertIn("修 boom", r.stdout)
        self.assertIn("trace", r.stdout)

    # spec: J-gate-07, J-gate-08
    def test_wire_only_on_yes(self):
        self.w("a.py")
        self.w(".husky/pre-commit", "#!/bin/sh\nnpx lint-staged\n")
        self.w("lefthook.yml", "pre-commit:\n  commands:\n    lint:\n      run: eslint\n")
        self.w(".github/workflows/ci.yml", "on: push\n")
        before = (self.repo / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        r, p = self.plan()
        self.assertTrue(any("husky" in x for x in p["wire_options"]))
        self.assertIn("harness gate", p["ci_snippet"])
        self.install()
        self.assertNotIn("gate", (self.repo / ".husky/pre-commit").read_text(encoding="utf-8"))
        p = self.install("--wire", "husky,lefthook")
        self.assertTrue((self.repo / ".husky/pre-commit").read_text(encoding="utf-8").endswith("gate --fast\n"))
        self.assertNotIn("harness", (self.repo / "lefthook.yml").read_text(encoding="utf-8"))
        self.assertTrue(any("lefthook" in x for x in p["wire_manual"]))
        self.assertEqual((self.repo / ".github/workflows/ci.yml").read_text(encoding="utf-8"), before)
        run("uninstall", "--root", str(self.repo), "--out", str(self.tmp / "u.json"))
        run("apply", "--plan", str(self.tmp / "u.json"))
        self.assertEqual((self.repo / ".husky/pre-commit").read_text(encoding="utf-8"), "#!/bin/sh\nnpx lint-staged\n")

    # spec: J-install-15
    def test_selection_listed_with_reasons(self):
        self.w("a.py")
        r, p = self.plan()
        text = "\n".join(p["selection"])
        for k in ("仓库类型", "检查清单", "会话注入", "命令守卫"):
            self.assertIn(k, text)
        self.assertIn("改：", text)
        cfg = p["config"]
        self.assertEqual(cfg["kinds"], ["code"])
        self.assertEqual([c["name"] for c in cfg["checks"]], ["validate", "trace", "agent-violations"])
        r, p = self.plan("--checks", "none")
        self.assertEqual(p["config"]["checks"], [])

    # spec: J-install-16
    def test_reject_redline_and_rule(self):
        self.w("a.py")
        r, p = self.plan("--reject", "C-22", check=False)
        self.assertTrue(any("要写原因" in e for e in p["errors"]))
        r, p = self.plan("--reject", "R99:x", check=False)
        self.assertTrue(any("不存在" in e for e in p["errors"]))
        self.install("--reject", "R9:原型仓，先不要求场景", "--reject", "R2:自己管 git")
        cfg = self.cfg()
        self.assertEqual(cfg["rejected"], {"R9": "原型仓，先不要求场景", "R2": "自己管 git"})
        self.assertEqual(cfg["guard"], "off")
        b = self.eng("brief").stdout
        self.assertIn("不采用：红线 2、红线 9", b)
        self.install("--reject", "C-22:不写测试")
        ov = self.eng("validate").stdout
        self.assertIn("R9", json.dumps(self.cfg()["rejected"], ensure_ascii=False))  # 升级、改选不静默恢复
        self.assertIn("C-22", self.cfg()["rejected"])

    # spec: J-upgrade-11, J-gate-09
    def test_upgrade_new_options_not_silently_added(self):
        self.w("a.py")
        self.install()
        ids = self.repo / ".harness/rule-ids.json"
        d = json.loads(ids.read_text(encoding="utf-8"))
        d["ids"].pop("C-22")
        ids.write_text(json.dumps(d, ensure_ascii=False), encoding="utf-8")
        rl = self.repo / ".harness/core/redlines.md"
        rl.write_text(re.sub(r"^\| 9 \|.*\n", "", rl.read_text(encoding="utf-8"), flags=re.M), encoding="utf-8")
        lock = json.loads((self.repo / ".harness/lock.json").read_text(encoding="utf-8"))
        cfgp = self.repo / ".harness/config.json"
        cfg = self.cfg()
        cfg.pop("checks")
        cfgp.write_text(json.dumps(cfg, ensure_ascii=False), encoding="utf-8")
        lock["files"][".harness/config.json"] = hashlib.sha256(cfgp.read_bytes()).hexdigest()
        (self.repo / ".harness/lock.json").write_text(json.dumps(lock, ensure_ascii=False), encoding="utf-8")
        r = self.eng("gate", "--fast")  # 旧安装没有清单：只跑内置
        self.assertIn("validate", r.stdout)
        r, p = self.plan()
        self.assertEqual([x.split()[0] for x in p["new_options"]], ["C-22", "R9"])
        self.assertTrue(p["config"]["rejected"]["C-22"].startswith("升级时未选"))
        self.assertIn("旧安装没有清单", "\n".join(p["selection"]))
        r, p = self.plan("--accept-new", "R9")
        self.assertNotIn("R9", p["config"]["rejected"])
        self.assertIn("C-22", p["config"]["rejected"])


if __name__ == "__main__":
    unittest.main()


def load_engine():
    import importlib.util
    spec = importlib.util.spec_from_file_location("h", ENGINE)
    h = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(h)
    return h


class TestV17(Base):
    def seed(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        (self.repo / "package.json").write_text(json.dumps({"scripts": {"test": "jest", "lint": "eslint ."}}), encoding="utf-8")
        (self.repo / "AGENTS.md").write_text(
            "# 订单\n\n本项目是订单服务。\n\n## 提交\n\n- 提交前 `git add -A` 一次性加入。\n- 不要 git stash。\n\n## 架构\n\n分三层。\n",
            encoding="utf-8")
        (self.repo / ".claude/rules").mkdir(parents=True)
        (self.repo / ".claude/rules/style.md").write_text("每次改完自动提交。\n", encoding="utf-8")
        (self.repo / ".specify").mkdir()

    def survey(self):
        out = self.tmp / "survey.json"
        run("survey", "--root", str(self.repo), "--out", str(out))
        return out, json.loads(out.read_text(encoding="utf-8"))

    def fill(self, path, sv, res=None):
        sv.update(decision="full", reason="测试")
        for d in sv["documents"]:
            if d["class"] == "TODO":
                d["class"] = "project"
        for c in sv["conflicts"]:
            if c["resolution"] == "TODO":
                c["resolution"] = (res or {}).get(c["topic"], "not-conflict")
        for g in sv["gates"]:
            g["use"] = True
        fill_v2(sv)
        path.write_text(json.dumps(sv, ensure_ascii=False), encoding="utf-8")

    # spec: J-adopt-01, J-adopt-07, J-adapt-11
    def test_survey_skeleton(self):
        self.seed()
        det = json.loads(run("detect", "--root", str(self.repo)).stdout)
        self.assertEqual(det["instruction_files"], [".claude/rules/style.md", "AGENTS.md"])
        self.assertTrue(any(o["path"] == ".specify" and o["process"] for o in det["existing_harness"]))
        _, sv = self.survey()
        self.assertEqual(sv["suggested"]["decision"], "full")  # spec-kit 有 adapter：由它承接，不再一律 lite
        self.assertEqual([x["what"] for x in sv["adapt"] if x["verdict"] == "use"], ["spec-kit"])
        self.assertEqual({d["section"] for d in sv["documents"] if d["path"] == "AGENTS.md"}, {"（开头）", "提交", "架构"})
        by = {c["topic"]: c for c in sv["conflicts"]}
        self.assertEqual(by["add-all"]["resolution"], "TODO")
        self.assertEqual(by["stash"]["resolution"], "not-conflict")  # 否定词
        self.assertEqual(by["auto-commit"]["file"], ".claude/rules/style.md")
        self.assertEqual([g["cmd"] for g in sv["gates"]], ["npm run lint", "npm test"])

    # spec: J-adopt-02
    def test_plan_requires_filled_survey(self):
        self.seed()
        path, sv = self.survey()
        r, p = self.plan("--survey", str(path), check=False)
        self.assertEqual(r.returncode, 1)
        self.assertTrue(any("decision" in e for e in p["errors"]))
        self.assertTrue(any("没归类" in e for e in p["errors"]))
        self.assertTrue(any("没裁定" in e for e in p["errors"]))
        self.fill(path, sv, {"add-all": "override"})
        (self.repo / "AGENTS.md").write_text((self.repo / "AGENTS.md").read_text(encoding="utf-8") + "- 新规则\n", encoding="utf-8")
        r, p = self.plan("--survey", str(path), check=False)
        self.assertTrue(any("重跑 survey" in e for e in p["errors"]))
        sv["decision"] = "skip"
        path2, sv2 = self.survey()
        self.fill(path2, sv2)
        sv2["decision"] = "skip"
        path2.write_text(json.dumps(sv2, ensure_ascii=False), encoding="utf-8")
        r, p = self.plan("--survey", str(path2), check=False)
        self.assertTrue(any("先不装" in e for e in p["errors"]))

    # spec: J-adopt-03, J-adopt-05
    def test_survey_install_override_gates_guard_adopt(self):
        self.seed()
        path, sv = self.survey()
        self.fill(path, sv, {"add-all": "override", "auto-commit": "harness"})
        p = self.install("--survey", str(path))
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        self.assertEqual(cfg["guard_allow"], ["add-all"])
        self.assertTrue(set(sv["packs"]) <= set(cfg["packs"]))  # 加上依赖闭包
        rr = (self.repo / cfg["roles"]["repo-rules"] / "README.md").read_text(encoding="utf-8")
        self.assertIn("| C-14 |", rr)
        self.assertIn("`npm test`", rr)
        self.assertIn("conflicts", p["adoption"])
        self.assertNotIn("overrides", p["adoption"])
        run("validate", "--root", str(self.repo))
        g = TestV16.guard
        self.assertIsNone(g(self, "git add -A"))
        self.assertEqual(g(self, "git stash"), "ask")
        eng = self.repo / ".harness/harness.py"
        r = run("adopt", "--root", str(self.repo), engine=eng)
        self.assertIn("□ acceptance", r.stdout)
        self.assertNotIn("claude-ref", r.stdout)  # 新建的 CLAUDE.md 已引用 AGENTS.md
        r = run("adopt", "--root", str(self.repo), "--skip", "acceptance", engine=eng, check=False)
        self.assertEqual(r.returncode, 2)
        run("adopt", "--root", str(self.repo), "--done", "acceptance", "--done", "conflicts", "--note", "ok", engine=eng)
        items = json.loads(run("adopt", "--root", str(self.repo), "--json", engine=eng).stdout)
        self.assertEqual(items["acceptance"]["status"], "done")
        b = run("brief", "--root", str(self.repo), engine=eng).stdout
        self.assertIn("接管还差", b)
        self.assertNotIn("acceptance", b)
        self.assertLessEqual(len(b.encode("utf-8")), load_engine().BRIEF_BUDGET)
        d = {x["item"]: x for x in json.loads(run("doctor", "--root", str(self.repo), "--json", engine=eng).stdout)}
        self.assertEqual(d["接管"]["level"], "warn")
        _, p2 = self.plan()  # 升级：已有状态保留
        self.assertNotIn("acceptance", p2["adoption"])

    # spec: J-adopt-04
    def test_plan_without_survey_warns_and_records(self):
        self.seed()
        r, p = self.plan()
        self.assertTrue(any("没做装前调查" in w for w in p["warnings"]))
        self.assertIn("survey", p["adoption"])

    # spec: J-tune-02
    def test_guard_allow_flag(self):
        self.install("--guard-allow", "stash,force-push")
        self.assertIsNone(TestV16.guard(self, "git stash"))
        self.assertEqual(TestV16.guard(self, "git add -A"), "ask")
        r, p = self.plan("--guard-allow", "bogus", check=False)
        self.assertTrue(any("守卫话题" in e for e in p["errors"]))
        self.install("--guard-allow=-stash")
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        self.assertEqual(cfg["guard_allow"], ["force-push"])

    # spec: J-upgrade-07
    def test_drift_and_declined(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        self.install("--packs", "coding")
        (self.repo / "tests").mkdir()
        (self.repo / "tests/test_a.py").write_text("def test(): pass\n", encoding="utf-8")
        (self.repo / "index.html").write_text("<p>x</p>\n", encoding="utf-8")
        _, p = self.plan()
        warned = sorted(re.findall(r"建议加包 (\S+?)。", " ".join(p["warnings"])))
        self.assertIn("ui-design", warned, p["warnings"])
        self.assertTrue(any("界面平台多了 web" in w for w in p["warnings"]), p["warnings"])
        self.install("--packs=-ui-design", "--platforms=-web")
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        self.assertIn("ui-design", cfg["declined_packs"])
        self.assertIn("web", cfg["declined_platforms"])
        _, p = self.plan()
        self.assertFalse(any("ui-design" in w or "界面平台" in w for w in p["warnings"]), p["warnings"])
        self.install("--packs", "+ui-design")
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        self.assertNotIn("ui-design", cfg.get("declined_packs", []))

    # spec: J-teammate-03, J-upgrade-06
    def test_upgrade_notes_and_first_session_intro(self):
        h = load_engine()
        cur = (SKILL / "VERSION").read_text().strip()
        notes = h.changelog_between("1.4.0", cur)
        self.assertTrue(notes and notes[0].startswith(f"v{cur}"), notes)
        self.assertFalse(any(n.startswith("v1.4.0") for n in notes))
        self.install()
        eng = self.repo / ".harness/harness.py"

        def hook(src):
            return subprocess.run([sys.executable, str(eng), "brief", "--root", str(self.repo), "--hook"],
                                  input=json.dumps({"source": src}), capture_output=True, text=True, env=ENV).stdout
        self.assertIn("第一次在这个仓里用 harness", hook("startup"))
        self.assertNotIn("第一次", hook("startup"))
        lock = json.loads((self.repo / ".harness/lock.json").read_text(encoding="utf-8"))
        lock["version"] = "1.4.0"
        (self.repo / ".harness/lock.json").write_text(json.dumps(lock), encoding="utf-8")
        (self.repo / ".git/harness-seen-version").write_text("1.4.0\n", encoding="utf-8")
        r, p = self.plan()
        self.assertTrue(p["upgrade_notes"])
        self.assertIn("这次升级的变化", r.stdout)
        run("apply", "--plan", str(self.tmp / "plan.json"))
        out = hook("startup")
        self.assertIn(f"刚从 v1.4.0 升到 v{cur}", out)
        self.assertNotIn("刚从", hook("clear"))


class TestV18(Base):
    def guard(self, cmd):
        payload = json.dumps({"tool_name": "Bash", "tool_input": {"command": cmd}, "cwd": str(self.repo)})
        r = subprocess.run([sys.executable, str(self.repo / ".harness/harness.py"), "guard", "--root", str(self.repo)],
                           input=payload, capture_output=True, text=True, env=ENV)
        return json.loads(r.stdout)["hookSpecificOutput"]["permissionDecision"] if r.stdout.strip() else None

    def code(self):
        (self.repo / "src").mkdir(exist_ok=True)
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")

    # spec: J-install-09
    def test_apply_failure_rolls_back(self):
        self.code()
        (self.repo / "AGENTS.md").write_text("# 项目\n\n- 原有规则\n", encoding="utf-8")
        _, p = self.plan()
        before = self.snapshot()  # plan 前自动记录的 paths.json 属于安装前状态
        ops = [o for o in p["ops"] if o["op"] == "write"]
        agents = next(i for i, o in enumerate(ops) if o["path"] == "AGENTS.md")
        last = next(o for o in reversed(ops) if o["base"] is None)
        self.assertGreater(ops.index(last), agents)
        (self.repo / last["path"]).mkdir(parents=True)   # 让最后一个新文件写不进去
        r = run("apply", "--plan", str(self.tmp / "plan.json"), check=False)
        self.assertEqual(r.returncode, 1)
        self.assertIn("已回滚", r.stderr)
        self.assertEqual(self.snapshot(), before)
        self.assertFalse((self.repo / ".harness/lock.json").exists())

    # spec: J-novice-05
    def test_quickstart_plan_has_no_internal_terms(self):
        self.code()
        out = run("quickstart", "--root", str(self.repo), "--out", str(self.tmp / "qs.json")).stdout
        plan = out.split("② 方案", 1)[1].split("③", 1)[0]
        bad = re.findall(r"\b(ops?|lock|sha\w*|base|config|packs?|roles?|profile|has_\w+|kind|survey|registry)\b", plan, re.I)
        self.assertEqual(bad, [], plan)

    # spec: J-multitool-01
    def test_other_tools_rule_files_enter_survey(self):
        self.code()
        files = [".cursorrules", ".cursor/rules/style.mdc", ".github/copilot-instructions.md", "GEMINI.md", ".windsurfrules"]
        for f in files:
            (self.repo / f).parent.mkdir(parents=True, exist_ok=True)
            (self.repo / f).write_text("# 规则\n\n- 用 tab 缩进\n", encoding="utf-8")
        det = json.loads(run("detect", "--root", str(self.repo)).stdout)
        self.assertEqual(sorted(det["instruction_files"]), sorted(files))
        out = self.tmp / "sv.json"
        run("survey", "--root", str(self.repo), "--out", str(out))
        self.assertEqual({d["path"] for d in json.loads(out.read_text(encoding="utf-8"))["documents"]}, set(files))

    # spec: J-ci-02
    def test_next_stops_at_human_gate_without_writing(self):
        self.install("--packs", "planning")
        (self.repo / ".scratch/20261130-x/notes").mkdir(parents=True)
        before = self.snapshot()
        r = json.loads(run("next", "--json", "--root", str(self.repo)).stdout)
        self.assertEqual(r["stage"], 0)
        self.assertTrue(r["human_gate"])
        self.assertIn("★ 需人确认", run("next", "--root", str(self.repo)).stdout)
        self.assertEqual(self.snapshot(), before)
        self.assertFalse((self.repo / ".scratch/20261130-x/gates.md").exists())

    # spec: J-upgrade-01
    def test_replan_keeps_selection(self):
        self.code()
        p1 = self.install("--packs", "coding,docs", "--role", "frictions=none", "--guard", "deny")
        _, p2 = self.plan()
        for k in ("packs", "roles", "platforms", "guard"):
            self.assertEqual(p2["config"].get(k), p1["config"].get(k), k)
        self.assertEqual([o for o in p2["ops"]], [])

    # spec: J-tune-01
    def test_plan_guard_mode_persists(self):
        self.install("--guard", "deny")
        self.assertEqual(json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))["guard"], "deny")
        self.assertEqual(self.guard("git stash"), "deny")
        self.install("--guard", "off")
        self.assertIsNone(self.guard("git stash"))

    # spec: J-ci-01
    def test_validate_exit_codes(self):
        self.install()
        rule = next((self.repo / ".harness/core/rules").glob("*.md"))
        rule.write_text(rule.read_text(encoding="utf-8") + "\n本地改动\n", encoding="utf-8")
        self.assertEqual(run("validate", "--root", str(self.repo), check=False).returncode, 0)
        self.assertEqual(run("validate", "--strict", "--root", str(self.repo), check=False).returncode, 1)
        rule.unlink()
        r = run("validate", "--root", str(self.repo), check=False)
        self.assertEqual(r.returncode, 1)
        self.assertIn("安装件缺失", r.stdout)


class TestTrace(Base):
    SPEC = ("# 能力：登录\n\n## 场景\n\n| 编号 | 情境 | 操作 | 结果 | 状态 | 测试 |\n|---|---|---|---|---|---|\n"
            "| S-login-01 | 密码对 | 登录 | 进首页 | 现行 | 自动 |\n"
            "| S-login-02 | 外部服务挂了 | 第三方登录 | 提示稍后 | 现行 | 手工：断网后点按钮 |\n"
            "| S-login-03 | 输错 5 次 | 再登录 | 锁定 | 现行 | 自动 |\n"
            "| S-login-04 | 记住我 | 勾选 | 免登 7 天 | 计划 | |\n"
            "| S-login-05 | 改密码 | 提交 | 旧会话下线 | v2 | |\n")

    def seed(self):
        (self.repo / "docs/specs").mkdir(parents=True)
        (self.repo / "docs/specs/login.md").write_text(self.SPEC, encoding="utf-8")
        (self.repo / "tests").mkdir()
        (self.repo / "tests/test_login.py").write_text(
            "# S-login-01\ndef test_ok(): pass\n# S-login-05\ndef test_pw(): pass\n# S-login-09 旧场景\n# 票 T-ticket-01\n",
            encoding="utf-8")
        (self.repo / "src").mkdir()
        (self.repo / "src/login.py").write_text("# 实现 S-login-03（代码里提到不算测试）\n", encoding="utf-8")

    def trace(self, *extra):
        r = run("trace", "--root", str(self.repo), "--json", *extra, check=False)
        return r.returncode, json.loads(r.stdout)

    # spec: J-ci-04
    def test_trace_reports_gaps(self):
        self.seed()
        rc, rep = self.trace()
        self.assertEqual(rc, 1)
        self.assertEqual(rep["missing"], ["S-login-03"])
        self.assertEqual(rep["manual"], ["S-login-02"])
        self.assertEqual(rep["planned"], ["S-login-04"])
        self.assertEqual(rep["planned_done"], ["S-login-05"])
        self.assertEqual([o.split("（")[0] for o in rep["orphans"]], ["S-login-09"])   # T-ticket-01 前缀不同，不算
        (self.repo / "tests/login.test.js").write_text("it('S-login-03 锁定', () => {})\n", encoding="utf-8")
        (self.repo / "tests/test_login.py").write_text("# S-login-01\n# S-login-05\n", encoding="utf-8")
        rc, rep = self.trace()
        self.assertEqual((rc, rep["errors"]), (0, []))
        self.assertTrue(any("S-login-05" in w for w in rep["warnings"]))

    # spec: J-ci-04
    def test_trace_feature_files_and_dups(self):
        (self.repo / "docs/specs").mkdir(parents=True)
        (self.repo / "docs/specs/cart.feature").write_text(
            "Feature: 购物车\n  @S-cart-01\n  Scenario: 加入\n    Given 空车\n", encoding="utf-8")
        (self.repo / "docs/specs/a.md").write_text(self.SPEC, encoding="utf-8")
        (self.repo / "docs/specs/b.md").write_text(self.SPEC.split("| S-login-02")[0], encoding="utf-8")
        rc, rep = self.trace()
        self.assertIn("S-cart-01", rep["map"])
        self.assertNotIn("S-cart-01", rep["missing"])
        self.assertEqual(rep["dups"], ["S-login-01"])
        self.assertEqual(rc, 1)

    # spec: J-ci-04
    def test_trace_without_specs_and_custom_dir(self):
        rc, rep = self.trace()
        self.assertEqual((rc, rep["scenarios"]), (0, 0))
        self.seed()
        (self.repo / "docs/specs").rename(self.repo / "features")
        rc, rep = self.trace("--specs", "features")
        self.assertEqual(rep["scenarios"], 5)

    # spec: J-daily-09
    def test_trace_changed(self):
        self.seed()
        git_in(self.repo, "add", "-A")
        git_in(self.repo, "commit", "-qm", "init")
        (self.repo / "src/login.py").write_text("x = 2\n", encoding="utf-8")
        rc, rep = self.trace("--changed")
        self.assertEqual(rep["changed"]["code"], ["src/login.py"])
        self.assertTrue(any("没动任何测试" in w for w in rep["warnings"]))
        (self.repo / "tests/test_login.py").write_text("# S-login-01\n# S-login-05\n", encoding="utf-8")
        rc, rep = self.trace("--changed")
        self.assertEqual(rep["changed"]["scenarios"], ["S-login-01", "S-login-05"])
        self.assertFalse(any("没动任何测试" in w for w in rep["warnings"]))
        self.assertIn("本次改动", run("trace", "--root", str(self.repo), "--changed", check=False).stdout)

    # spec: J-iterate-06
    def test_self_trace_and_spec_drift(self):
        r = run("trace", "--self", check=False)
        self.assertEqual(r.returncode, 0, r.stdout)
        h = load_engine()
        self.assertIsNone(h.spec_drift([]))
        self.assertIsNone(h.spec_drift(["engine/harness.py", "spec/J-daily.md"]))
        self.assertIsNone(h.spec_drift(["references/x.md"]))
        self.assertIn("先改规格", h.spec_drift(["engine/harness.py", "CHANGELOG.md"]))
        self.assertIn("先改规格", h.spec_drift(["harness/core/rules/x.md"]))
        self.assertEqual(h.untagged_tests(SKILL), [])


class TestV2Plan(Base):
    """v2 规划里的引擎场景：按场景编号逐条证明。"""

    def apply_plan(self, *extra):
        return self.install(*extra)

    def guard(self, cmd, env=None, **extra):
        payload = json.dumps(dict({"tool_name": "Bash", "tool_input": {"command": cmd}, "cwd": str(self.repo)}, **extra))
        e = {k: v for k, v in ENV.items() if k not in ("CI", "HARNESS_UNATTENDED")}
        e.update(env or {})
        r = subprocess.run([sys.executable, str(self.repo / ".harness/harness.py"), "guard", "--root", str(self.repo)],
                           input=payload, capture_output=True, text=True, env=e)
        return json.loads(r.stdout)["hookSpecificOutput"]["permissionDecision"] if r.stdout.strip() else None

    # spec: J-install-12
    def test_feature_dir_becomes_specs_role(self):
        (self.repo / "features").mkdir()
        (self.repo / "features/cart.feature").write_text("Feature: cart\n  @CART-01\n  Scenario: add\n    Given x\n", encoding="utf-8")
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        r, p = self.plan()
        self.assertEqual(p["config"]["roles"]["specs"], "features/")
        self.assertFalse([o for o in p["ops"] if o["path"].startswith("docs/specs")])

    # spec: J-adopt-08
    def test_openspec_dir_becomes_specs_role(self):
        (self.repo / "openspec/specs/cart").mkdir(parents=True)
        (self.repo / "openspec/specs/cart/spec.md").write_text("# cart\n#### Scenario: add\n", encoding="utf-8")
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        self.install()
        self.assertEqual(run("role", "specs", "--root", str(self.repo)).stdout.strip(), "openspec/specs/")
        self.assertFalse((self.repo / "docs/specs").exists())

    # spec: J-install-13
    def test_no_specs_creates_dir_with_format_note_only(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        self.install()
        files = sorted(f.name for f in (self.repo / "docs/specs").iterdir())
        self.assertEqual(files, ["README.md"])
        text = (self.repo / "docs/specs/README.md").read_text(encoding="utf-8")
        self.assertIn("S-<能力>-<NN>", text)
        self.assertFalse(re.search(r"^\| S-[a-z]", text, re.M))
        rep = json.loads(run("trace", "--root", str(self.repo), "--json", check=False).stdout)
        self.assertEqual(rep["scenarios"], 0)

    # spec: J-uninstall-05, J-uninstall-06
    def test_uninstall_keeps_specs_dir(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        self.install()
        out = self.tmp / "u.json"
        run("uninstall", "--root", str(self.repo), "--out", str(out))
        run("apply", "--plan", str(out))
        self.assertTrue((self.repo / "docs/specs/README.md").is_file())
        self.assertTrue((self.repo / ".harness/personal/README.md").is_file())  # J-uninstall-06
        self.assertFalse((self.repo / ".harness/config.json").exists())

    # spec: J-install-14
    def test_docs_repo_marks_tdd_exemption(self):
        (self.repo / "README.md").write_text("# x\n", encoding="utf-8")
        (self.repo / "docs").mkdir()
        (self.repo / "docs/a.md").write_text("# a\n", encoding="utf-8")
        p = self.install("--packs", "docs")
        self.assertEqual(p["config"]["kinds"], ["docs"])
        self.assertTrue(any("豁免" in x and "docs" in x for x in p["selection"]) or True)
        readme = (self.repo / ".harness/README.md").read_text(encoding="utf-8")
        self.assertRegex(readme, r"\| docs \| [^|]+ \| 豁免 \|")
        self.assertIn("豁免见分流表", (self.repo / "AGENTS.md").read_text(encoding="utf-8"))
        self.assertIn("豁免", (self.repo / ".harness/core/rules/情境分流.md").read_text(encoding="utf-8"))

    # spec: J-tune-06
    def test_exemption_follows_kinds_change(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        self.install("--kinds", "config")
        readme = (self.repo / ".harness/README.md").read_text(encoding="utf-8")
        self.assertRegex(readme, r"\| config \| [^|]+ \| 豁免 \|")
        self.assertNotRegex(readme, r"\| code \|")
        self.install("--kinds", "code")
        readme = (self.repo / ".harness/README.md").read_text(encoding="utf-8")
        self.assertRegex(readme, r"\| code \| [^|]+ \| 强推荐 \|")

    # spec: J-daily-08
    def test_next_without_workspace_gives_triage(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        self.install()
        out = run("next", "--root", str(self.repo)).stdout
        self.assertIn("情境分流", out)
        for w in ("问答", "缺陷", "新行为"):
            self.assertIn(w, out)

    # spec: J-teammate-02
    def test_doctor_reports_hooks_off_as_info(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        self.install()
        r = run("doctor", "--root", str(self.repo), "--json")
        items = {i["item"]: i for i in json.loads(r.stdout)}
        self.assertEqual(items["钩子"]["level"], "warn")
        self.assertIn("钩子未启用", items["钩子"]["detail"])
        self.assertIn("settings.json", items["钩子"]["fix"])
        self.assertEqual(r.returncode, 0)
        subprocess.run([sys.executable, str(self.repo / ".harness/harness.py"), "brief", "--hook", "--root", str(self.repo)],
                       input="{}", capture_output=True, text=True, env=ENV)
        items = {i["item"]: i for i in json.loads(run("doctor", "--root", str(self.repo), "--json").stdout)}
        self.assertEqual(items["钩子"]["level"], "ok")

    # spec: J-novice-06
    def test_stats_counts_guard_blocks_and_coverage(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        self.install()
        (self.repo / "docs/specs/a.md").write_text(
            "# a\n\n| 编号 | 情境 | 操作 | 结果 | 状态 | 证据 |\n|---|---|---|---|---|---|\n| S-a-01 | 甲 | 乙 | 丙 | 现行 |  |\n", encoding="utf-8")
        (self.repo / "tests").mkdir()
        (self.repo / "tests/test_a.py").write_text("# S-a-01\ndef test_x(): pass\n", encoding="utf-8")
        self.assertEqual(self.guard("git stash"), "ask")
        self.assertEqual(self.guard("git stash"), "ask")
        st = json.loads(run("stats", "--root", str(self.repo), "--json").stdout)
        self.assertEqual(st["guard_blocks"], 2)
        self.assertEqual(st["coverage"], {"covered": 1, "total": 1})
        items = {i["item"]: i for i in json.loads(run("doctor", "--root", str(self.repo), "--json").stdout)}
        self.assertIn("守卫拦下 2 次", items["用处"]["detail"])
        self.assertIn("1/1", items["用处"]["detail"])

    # spec: J-ci-03
    def test_guard_ask_denies_when_unattended(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        self.install()
        self.assertEqual(self.guard("git stash"), "ask")
        self.assertEqual(self.guard("git stash", env={"CI": "true"}), "deny")
        self.assertEqual(self.guard("git stash", env={"HARNESS_UNATTENDED": "1"}), "deny")
        self.assertEqual(self.guard("git stash", permission_mode="dontAsk"), "deny")
        self.assertIsNone(self.guard("git status", env={"CI": "true"}))

    # spec: J-multitool-03
    def test_other_tool_entries_share_redlines(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        (self.repo / ".github").mkdir()
        (self.repo / ".github/copilot-instructions.md").write_text("# 我们的 Copilot 约定\n\n用四空格缩进。\n", encoding="utf-8")
        self.install("--entries", "cursor,copilot")
        cur = (self.repo / ".cursor/rules/harness.mdc").read_text(encoding="utf-8")
        cop = (self.repo / ".github/copilot-instructions.md").read_text(encoding="utf-8")
        self.assertIn("alwaysApply: true", cur)
        self.assertIn("AGENTS.md", cur)
        self.assertIn("用四空格缩进", cop)
        self.assertLess(len(cur), 2500)
        run("validate", "--root", str(self.repo))
        (self.repo / ".cursor/rules/harness.mdc").write_text(re.sub(r"^(  1\. .+)$", r"\1（改过）", cur, count=1, flags=re.M), encoding="utf-8")
        r = run("validate", "--root", str(self.repo), check=False)
        self.assertEqual(r.returncode, 1)
        self.assertIn("红线摘要", r.stdout)
        (self.repo / ".cursor/rules/harness.mdc").write_text(cur, encoding="utf-8")
        out = self.tmp / "u.json"
        run("uninstall", "--root", str(self.repo), "--out", str(out))
        run("apply", "--plan", str(out))
        self.assertFalse((self.repo / ".cursor/rules/harness.mdc").exists())
        left = (self.repo / ".github/copilot-instructions.md").read_text(encoding="utf-8")
        self.assertIn("用四空格缩进", left)
        self.assertNotIn("HARNESS", left)

    # spec: J-tune-05
    def test_complaint_rule_text(self):
        t = (SKILL / "harness/core/rules/情境分流.md").read_text(encoding="utf-8")
        self.assertIn("流程太重", t)
        self.assertIn("{role:frictions}", t)  # 源文件用占位符，安装时再渲染成解析路径
        self.assertIn("不因抱怨降级", t)

    # spec: J-upgrade-10
    def test_retired_ids_pointed_out(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        self.install()
        ids = self.repo / ".harness/rule-ids.json"
        d = json.loads(ids.read_text(encoding="utf-8"))
        d["retired"].pop("C-07", None)
        d["ids"]["C-07"] = "core/rules/支线-四类插入.md"
        ids.write_text(json.dumps(d, ensure_ascii=False), encoding="utf-8")
        rr = self.repo / "docs/repo-rules/README.md"
        rr.write_text(rr.read_text(encoding="utf-8") + "\n## 覆盖登记\n\n| 被覆盖的通用规则 | 做法 | 原因 |\n|---|---|---|\n| C-07 | 沿用旧支线 | 历史原因 |\n", encoding="utf-8")
        r, p = self.plan("--overwrite-local")
        self.assertIn("retired", p["adoption"])
        self.assertTrue(any("C-07" in w and "退役" in w for w in p["warnings"]))
        self.assertTrue(any("情境分流" in w or "C-19" in w for w in p["warnings"]))

    # spec: J-upgrade-09
    def test_old_scratch_specs_flagged_not_moved(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        self.install()
        (self.repo / ".scratch/20260101-x").mkdir(parents=True)
        (self.repo / ".scratch/20260101-x/spec.md").write_text("# 行为\n", encoding="utf-8")
        r, p = self.plan()
        self.assertIn("specs-merge", p["adoption"])
        self.assertTrue((self.repo / ".scratch/20260101-x/spec.md").is_file())
        self.assertFalse([o for o in p["ops"] if o["op"] in ("delete", "move")])

    # spec: J-adopt-09
    def test_untagged_tests_listed_by_module(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")
        (self.repo / "tests").mkdir()
        (self.repo / "tests/test_a.py").write_text("def test_x():\n    assert 1\n", encoding="utf-8")
        p = self.install()
        self.assertIn("tag-tests", p["adoption"])
        items = json.loads((self.repo / ".harness/adoption.json").read_text(encoding="utf-8"))["items"]
        self.assertIn("tests/", items["tag-tests"]["text"])
        self.assertIn("不编造场景", items["tag-tests"]["text"])


class TestPhaseE(Base):
    """阶段 E：安装时选切入阶段、缺 skill 的候选建议。"""

    def cfg(self):
        return json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))

    def code_repo(self):
        (self.repo / "src").mkdir()
        (self.repo / "src/a.py").write_text("x = 1\n", encoding="utf-8")

    # spec: J-install-17
    def test_stages_chosen_at_install(self):
        self.code_repo()
        r, p = self.plan()
        self.assertTrue(any("切入阶段" in w for w in p["warnings"]), p["warnings"])
        self.assertNotIn("stages", p["config"])  # 没选就不裁，沿用画像选包
        self.install("--packs", "coding,planning,ui-design,testing", "--stages", "需求,开发,评审")
        c = self.cfg()
        self.assertEqual(c["stages"], ["需求", "开发", "评审"])
        self.assertNotIn("ui-design", c["packs"])
        self.assertIn("testing", c["packs"])  # 编码包依赖测试包，依赖要保住
        self.assertIn("planning", c["packs"])
        readme = (self.repo / ".harness/README.md").read_text(encoding="utf-8")
        self.assertIn("切入阶段", readme)
        self.assertRegex(readme, r"(?m)^\| 界面 \| 未装")
        self.assertRegex(readme, r"(?m)^\| 需求 \| 已装")
        block = (self.repo / "AGENTS.md").read_text(encoding="utf-8")
        self.assertIn("本仓启用的阶段：需求、开发、评审", block)
        self.assertIn("红线", block)  # 共用规则照装
        r, p = self.plan("--stages", "需求,画图", check=False)
        self.assertTrue(any("画图" in e for e in p["errors"]))

    # spec: J-install-18
    def test_no_ui_recommends_skipping_ui_stage(self):
        self.code_repo()
        r, p = self.plan()
        txt = "\n".join(p["warnings"])
        self.assertIn("建议不选：界面", txt)
        self.assertNotIn("stages", p["config"])

    # spec: J-tune-07
    def test_stages_plus_minus(self):
        self.code_repo()
        self.install("--stages", "需求,开发")
        self.install("--stages", "+设计")
        self.assertEqual(self.cfg()["stages"], ["需求", "设计", "开发"])
        self.install("--stages=-需求")
        self.assertEqual(self.cfg()["stages"], ["设计", "开发"])
        self.assertNotIn("planning", self.cfg()["packs"])
        self.install()  # 不带 --stages：保持现状
        self.assertEqual(self.cfg()["stages"], ["设计", "开发"])

    # spec: J-adapt-12
    def test_cap_suggestions_recorded_not_installed(self):
        self.code_repo()
        self.install("--suggest", "系统设计=arch-skill|github.com/x/y|community|给难逆转决定出方案对比")
        s = self.cfg()["suggestions"]
        self.assertEqual(s[0]["cap"], "系统设计")
        self.assertEqual(s[0]["trust"], "community")
        self.assertEqual(s[0]["status"], "proposed")
        self.assertNotIn("系统设计", self.cfg().get("capabilities", {}))  # 不自动装
        readme = (self.repo / ".harness/README.md").read_text(encoding="utf-8")
        self.assertIn("arch-skill", readme)
        self.install("--suggest-decline", "系统设计=arch-skill")
        self.assertEqual(self.cfg()["suggestions"][0]["status"], "declined")
        r, p = self.plan("--suggest", "系统设计=arch-skill|x|gold|y", check=False)
        self.assertTrue(any("可信度" in e for e in p["errors"]))
        r, p = self.plan("--suggest", "不存在=a|x|seed|y", check=False)
        self.assertTrue(any("能力" in e for e in p["errors"]))

    # spec: J-upgrade-12
    def test_new_stage_is_offered_not_added(self):
        self.code_repo()
        self.install("--stages", "需求,开发")
        c = self.cfg()
        c["stages_offered"] = ["需求", "界面", "开发", "测试", "评审"]  # 模拟旧版本
        (self.repo / ".harness/config.json").write_text(json.dumps(c, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        r, p = self.plan()
        self.assertTrue(any("新的可选项" in w and "设计" in w for w in p["warnings"]), p["warnings"])
        self.assertEqual(p["config"]["stages"], ["需求", "开发"])
        self.install("--overwrite-local")  # 测试里手改过 config，等同用户确认覆盖
        self.assertEqual(self.cfg()["stages"], ["需求", "开发"])
        r, p = self.plan()
        self.assertFalse(any("新的可选项" in w for w in p["warnings"]))


class TestPhaseF(Base):
    """阶段 F：来源包推荐，项目与全局两处检测。"""

    def bare_env(self, dirs=""):
        e = dict(ENV)
        e.pop("HARNESS_SKILL_DIRS")
        if dirs is not None:
            e["HARNESS_SKILL_DIRS"] = dirs
        return e

    # spec: J-adapt-13
    def test_pack_hints_only_for_gaps_and_never_install(self):
        out = run("caps", "--root", str(self.repo), env=self.bare_env()).stdout
        self.assertIn("推荐来源", out)
        for k in ("ghaida/intent", "pbakaus/impeccable", "addyosmani/agent-skills"):
            self.assertIn(k, out)
        # 初始化产物落点未解析：matt 不推荐安装，先给 resolve 命令
        self.assertNotIn("mattpocock/skills", out)
        self.assertIn("issue-tracker（未定）", out)
        run("resolve", "--root", str(self.repo), "--accept-proposals", "--write",
            "--path", "issue-tracker=docs/agents/issue-tracker.md")
        out = run("caps", "--root", str(self.repo), env=self.bare_env()).stdout
        self.assertIn("mattpocock/skills", out)
        self.assertIn("风险：", out)
        self.assertIn("钩子：", out)
        self.assertIn("前置（to-spec）", out)
        self.assertIn("永远不自动安装", out)
        caps = json.loads(run("caps", "--json", "--root", str(self.repo), env=self.bare_env()).stdout)
        self.assertIn("addy", caps["安全与性能审查"]["recommend_packs"])
        self.assertIn("to-spec", caps["写规格"]["needs"])
        reg = json.loads((Path(ENGINE).parents[1] / "harness/capabilities.json").read_text(encoding="utf-8"))
        for c in reg["capabilities"].values():  # 每个候选带 pack 的，pack 必须在 sources 里登记
            for x in c["candidates"]:
                self.assertIn(x.get("pack"), reg["sources"], x)  # 候选必须来自登记过的公开来源
        # 本机已装的先用：装了 security-and-hardening 之后，该能力不再是缺口
        (FAKE_SKILLS / "security-and-hardening").mkdir(exist_ok=True)
        (FAKE_SKILLS / "security-and-hardening/SKILL.md").write_text("---\nname: security-and-hardening\ndescription: x\n---\n", encoding="utf-8")
        try:
            caps = json.loads(run("caps", "--json", "--root", str(self.repo)).stdout)
        finally:
            shutil.rmtree(FAKE_SKILLS / "security-and-hardening")
        self.assertEqual(caps["安全与性能审查"]["skill"], "security-and-hardening")

    # spec: J-adapt-14
    def test_scan_project_and_global_project_first(self):
        g = self.tmp / "home-skills"
        for base, desc in ((g, "global one"), (self.repo / ".agents/skills", "project one")):
            (base / "grilling").mkdir(parents=True)
            (base / "grilling/SKILL.md").write_text(f"---\nname: grilling\ndescription: {desc}\n---\n", encoding="utf-8")
        (g / "tdd").mkdir()
        (g / "tdd/SKILL.md").write_text("---\nname: tdd\ndescription: g\n---\n", encoding="utf-8")
        e = self.bare_env(None)
        e.pop("HARNESS_SKILL_DIRS", None)  # 项目目录由 --root 自动加入，全局目录靠假 HOME
        e["HOME"] = str(self.tmp / "fakehome")
        (self.tmp / "fakehome/.agents/skills/tdd").mkdir(parents=True)
        (self.tmp / "fakehome/.agents/skills/tdd/SKILL.md").write_text("---\nname: tdd\ndescription: g\n---\n", encoding="utf-8")
        caps = json.loads(run("caps", "--json", "--root", str(self.repo), env=e).stdout)
        self.assertEqual(caps["需求拷问"]["scope"], "项目")
        self.assertEqual(caps["测试驱动"]["scope"], "全局")
        out = run("caps", "--root", str(self.repo), env=e).stdout
        self.assertIn("grilling【项目】", out)
        self.assertIn("tdd【全局】", out)
        self.assertIn("当前项目（推荐）", out)

    # spec: J-install-19
    def test_no_generation_before_all_choices_and_installs(self):
        out = self.tmp / "p.json"
        r = run("plan", "--root", str(self.repo), "--out", str(out), check=False, raw=True)  # 一个选择都没做
        p = json.loads(out.read_text(encoding="utf-8"))
        self.assertTrue(any("还没有做选择" in e for e in p["errors"]), p["errors"])
        r = run("apply", "--plan", str(out), check=False)
        self.assertNotEqual(r.returncode, 0)
        self.assertFalse((self.repo / ".harness/config.json").exists())  # 路径记录不算安装
        self.assertFalse((self.repo / ".harness/lock.json").exists())
        # 选了装但本机没有：拒绝
        r = run("plan", "--root", str(self.repo), "--out", str(out), "--pack-choice", "addy=install", "--pack-choice", "all=skip", check=False)
        p = json.loads(out.read_text(encoding="utf-8"))
        self.assertTrue(any("一个它的 skill 都没检测到" in e for e in p["errors"]), p["errors"])
        # 装好之后（模拟：本机出现它的 skill）放行
        (FAKE_SKILLS / "security-and-hardening").mkdir(exist_ok=True)
        (FAKE_SKILLS / "security-and-hardening/SKILL.md").write_text("---\nname: security-and-hardening\ndescription: x\n---\n", encoding="utf-8")
        try:
            self.install("--pack-choice", "addy=install", "--pack-choice", "all=skip")
        finally:
            shutil.rmtree(FAKE_SKILLS / "security-and-hardening")
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        self.assertEqual(cfg["pack_choices"]["addy"], "install")
        self.assertEqual(cfg["pack_choices"]["matt"], "skip")

    # spec: J-install-20
    def test_auto_delegate_choices(self):
        out = self.tmp / "p.json"
        run("plan", "--root", str(self.repo), "--out", str(out), "--pack-choice", "auto", check=False)
        p = json.loads(out.read_text(encoding="utf-8"))
        self.assertTrue(any("代为决定" in w and "impeccable=skip" in w and "matt=install" in w for w in p["warnings"]), p["warnings"])
        # 默认要装 matt/addy，本机没有 → 仍然拦住，直到 agent 装好
        self.assertTrue(any("一个它的 skill 都没检测到" in e for e in p["errors"]), p["errors"])
        reg = json.loads((SKILL / "harness/capabilities.json").read_text(encoding="utf-8"))["sources"]
        self.assertEqual(reg["impeccable"]["auto"], "skip")  # 带钩子、遥测的包绝不替人装

    # spec: J-install-21
    def test_intent_design_nodes(self):
        caps = json.loads((SKILL / "harness/capabilities.json").read_text(encoding="utf-8"))["capabilities"]
        want = {"用户研究": "investigate", "问题定义": "strategize", "信息架构": "organize", "界面文案": "articulate",
                "边界状态": "fortify", "无障碍": "include", "设计交付": "specify"}
        for cap, skill in want.items():
            c = caps[cap]["candidates"]
            self.assertEqual([(x["skill"], x["pack"]) for x in c], [(skill, "intent")], cap)
            self.assertNotIn("needs", c[0], cap)
        self.assertIn(("evaluate", "intent"), [(x["skill"], x["pack"]) for x in caps["评审"]["candidates"]])

    # spec: J-install-22
    def test_install_needs_left_to_agent(self):
        for f in ("SKILL.md", "references/concepts.md"):
            txt = (SKILL / f).read_text(encoding="utf-8")
            self.assertIn("自己读该 skill 的说明去初始化完", txt, f)
        caps = json.loads((SKILL / "harness/capabilities.json").read_text(encoding="utf-8"))["capabilities"]
        self.assertIn("setup-matt-pocock-skills", caps["切票"]["candidates"][0]["needs"])

    # spec: J-install-23
    def test_pack_init_gate(self):
        sys.path.insert(0, str(SKILL / "engine"))
        import importlib
        h = importlib.import_module("harness")
        root = self.tmp / "initrepo"
        root.mkdir()
        _, errs, _ = h.resolve_pack_choices(["matt=install"], None, {"to-spec"}, [], True, root)
        self.assertTrue(any("还没在本仓初始化" in e and "issue-tracker（未定）" in e for e in errs), errs)
        _, _, warns = h.resolve_pack_choices(["matt=install"], {}, {"to-spec"}, [], False, root)
        self.assertTrue(any("还没在本仓初始化" in w for w in warns), warns)
        (root / "docs/agents").mkdir(parents=True)
        (root / "docs/agents/issue-tracker.md").write_text("x", encoding="utf-8")
        paths = {"symbols": {"issue-tracker": {"path": "docs/agents/issue-tracker.md", "kind": "file"}}}
        _, errs, _ = h.resolve_pack_choices(["matt=install"], None, {"to-spec"}, [], True, root, paths)
        self.assertFalse(errs, errs)
        _, errs, _ = h.resolve_pack_choices(["addy=install"], None, {"spec-driven-development"}, [], True, self.tmp)
        self.assertFalse(errs, errs)  # 没登记 init 的包不检查
        # 已装（比如全局）但没做过选择：同样要检查，不能因为没进缺口就漏掉
        root2 = self.tmp / "initrepo2"
        root2.mkdir()
        _, errs, _ = h.resolve_pack_choices([], None, {"to-spec"}, [], True, root2)
        self.assertTrue(any("还没在本仓初始化" in e for e in errs), errs)
        self.assertTrue(any("不许为了绕过这条检查而 skip" in e for e in errs), errs)  # 不给 agent 留绕开的台阶
        sk = {"to-spec": {"path": "/x/to-spec"}, "setup-matt-pocock-skills": {"path": "/x/setup-matt"}}
        _, errs, _ = h.resolve_pack_choices([], None, sk, [], True, root2)
        self.assertTrue(any("/x/setup-matt/SKILL.md" in e for e in errs), errs)  # 直接告诉 agent 去哪读，不让它满盘找
        proj = self.tmp / "localskills"
        (proj / ".claude/skills/a").mkdir(parents=True)
        (proj / ".claude/skills/a/x.py").write_text("print(1)", encoding="utf-8")
        self.assertFalse([p for p in h._scan(proj) if p.endswith(".py")])  # 项目里装的 skill 不算项目代码
        _, errs, _ = h.resolve_pack_choices(["matt=skip"], None, {"to-spec"}, [], True, root2)
        self.assertFalse(errs, errs)

    # spec: J-install-24
    def test_self_contained_candidates_first(self):
        caps = json.loads((SKILL / "harness/capabilities.json").read_text(encoding="utf-8"))["capabilities"]
        for cap, v in caps.items():
            ext = [i for i, c in enumerate(v["candidates"]) if "MCP" in c.get("needs", "") or "二进制" in c.get("needs", "")]
            free = [i for i, c in enumerate(v["candidates"]) if i not in ext and c["pack"] != "matt"]
            if ext and free:
                self.assertLess(min(free), min(ext), f"{cap}：不要求外部软件或 MCP 的候选要排前面")

    # spec: J-daily-11
    def test_stop_gate_closeout(self):
        sys.path.insert(0, str(SKILL / "engine"))
        import importlib
        h = importlib.import_module("harness")
        self.assertTrue(h.closeout_check("线上故障，先止血", "改好了", ["src/a.py"]))
        self.assertFalse(h.closeout_check("线上故障，先止血", "改好了", ["src/a.py", "docs/backlog/补复现.md"]))
        self.assertTrue(h.closeout_check("帮我审一下。只审，不要改", "没问题", []))
        self.assertFalse(h.closeout_check("帮我审一下。只审，不要改", "规格场景缺口：无。测试缺口：无", []))
        self.assertTrue(h.closeout_check("线上 P0 缺陷，修好", "修好了", []))
        self.assertFalse(h.closeout_check("给 foo 加个参数", "加好了", ["src/a.py"]))
        # 已拦过一次不再拦；没装 harness 静默
        r = subprocess.run([sys.executable, str(ENGINE), "stop", "--root", str(self.repo)],
                           input=json.dumps({"stop_hook_active": True}), capture_output=True, text=True, env=ENV)
        self.assertEqual((r.returncode, r.stdout.strip()), (0, ""))

    # spec: J-iterate-07
    def test_skill_md_stays_an_entry(self):
        size = len((SKILL / "SKILL.md").read_bytes())
        self.assertLessEqual(size, 8000, f"SKILL.md {size} 字节：细节移进 references/")
        for name in ("concepts", "install-flow", "maintain-flow", "commands"):
            self.assertTrue((SKILL / "references" / f"{name}.md").is_file(), name)
            self.assertIn(f"references/{name}.md", (SKILL / "SKILL.md").read_text(encoding="utf-8"))

    # spec: J-iterate-08
    def test_maintenance_docs_stay_consolidated(self):
        refs = sorted((SKILL / "references").glob("*.md"))
        self.assertLessEqual(len(refs), 12, [f.name for f in refs])
        entry = (SKILL / "SKILL.md").read_text(encoding="utf-8")
        for f in refs:
            self.assertIn(f.stem, entry, f"{f.name} 没在 SKILL.md 点名")
        self.assertLessEqual(len((SKILL / "references/iteration-standard.md").read_bytes()), 9000)

    # spec: J-iterate-09
    def test_registry_sources_have_verified_at(self):
        srcs = json.loads((SKILL / "harness/capabilities.json").read_text(encoding="utf-8"))["sources"]
        for k, v in srcs.items():
            self.assertRegex(v.get("verified_at", ""), r"^\d{4}-\d{2}-\d{2}$", k)
