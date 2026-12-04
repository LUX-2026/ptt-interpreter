#!/usr/bin/env python3
"""阶段二新增能力的独立测试：personal 文档角色与 links 命令。

不依赖 engine/install.py、engine/build.py；直接调用 engine/harness.py。
运行：python3 -m unittest tests.test_stage2_features -v
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SKILL = Path(__file__).resolve().parent.parent
ENGINE = SKILL / "engine" / "harness.py"
_ISO = Path(tempfile.mkdtemp(prefix="harness-stage2-iso-"))
ENV = dict(os.environ, HARNESS_REGISTRY=str(_ISO / "registry.json"),
           HARNESS_HARVEST_STATE=str(_ISO / "harvest.json"),
           HARNESS_SKILL_DIRS=str(_ISO / "skills"))
(_ISO / "skills").mkdir(parents=True, exist_ok=True)


def run(*args, cwd=None, engine=ENGINE, check=True):
    if args and args[0] == "plan" and Path(engine).resolve() == ENGINE.resolve():
        root = None
        for i, x in enumerate(args):
            if x == "--root" and i + 1 < len(args):
                root = Path(args[i + 1])
        root = (root or Path.cwd()).resolve()
        if not (root / ".harness" / "paths.json").is_file():
            subprocess.run([sys.executable, str(ENGINE), "resolve", "--root", str(root),
                            "--accept-proposals", "--write"], capture_output=True, text=True, env=ENV)
    r = subprocess.run([sys.executable, str(engine), *args], cwd=cwd,
                       capture_output=True, text=True, env=ENV)
    if check and r.returncode != 0:
        raise AssertionError(f"命令失败 {args}\nstdout:\n{r.stdout}\nstderr:\n{r.stderr}")
    return r


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="harness-stage2-"))
        self.repo = self.tmp / "repo"
        self.repo.mkdir()
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True)

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def install(self):
        out = self.tmp / "plan.json"
        run("plan", "--root", str(self.repo), "--packs", "none",
            "--pack-choice", "all=skip", "--out", str(out))
        run("apply", "--plan", str(out))
        return out


class TestPersonalRole(Base):
    # spec: J-install-25, J-uninstall-06
    def test_personal_role_install_status_uninstall(self):
        self.install()
        personal = self.repo / ".harness" / "personal"
        self.assertTrue((personal / "README.md").is_file())
        self.assertTrue((personal / ".gitignore").is_file())
        cfg = json.loads((self.repo / ".harness/config.json").read_text(encoding="utf-8"))
        self.assertEqual(cfg["roles"]["personal"], ".harness/personal/")
        lock = json.loads((self.repo / ".harness/lock.json").read_text(encoding="utf-8"))
        self.assertFalse(any(p.startswith(".harness/personal/") for p in lock["files"]))

        (personal / "本机偏好.md").write_text("# 本机偏好\n\n- 只用本地镜像\n", encoding="utf-8")

        def ignored(rel):
            r = subprocess.run(["git", "-C", str(self.repo), "check-ignore", "-q", rel],
                               capture_output=True, text=True)
            return r.returncode == 0

        self.assertTrue(ignored(".harness/personal/本机偏好.md"))
        self.assertTrue(ignored(".harness/personal/sub/README.md"))  # 只放行目录根，嵌套 README 也算个人内容
        self.assertFalse(ignored(".harness/personal/README.md"))

        st = run("status", "--root", str(self.repo)).stdout
        self.assertNotIn("不属于安装件", st)
        self.assertNotIn("本机偏好.md", st)
        val = run("validate", "--root", str(self.repo)).stdout
        self.assertIn("OK", val)

        doc = json.loads(run("doctor", "--root", str(self.repo), "--json").stdout)
        self.assertFalse([x for x in doc if x["item"] == "个人规则" and x["level"] == "fail"])

        out = self.tmp / "un.json"
        un = run("uninstall", "--root", str(self.repo), "--out", str(out)).stdout
        self.assertIn("个人规则，卸载不删", un)
        run("apply", "--plan", str(out))
        self.assertTrue((personal / "README.md").is_file())
        self.assertTrue((personal / "本机偏好.md").is_file())
        self.assertFalse((self.repo / ".harness/config.json").exists())

    # spec: J-install-25
    def test_doctor_flags_tracked_personal_rule(self):
        self.install()
        secret = self.repo / ".harness" / "personal" / "本机偏好.md"
        secret.write_text("- 不随仓库发布\n", encoding="utf-8")
        nested = secret.parent / "sub" / "README.md"
        nested.parent.mkdir()
        nested.write_text("- 嵌套目录里的个人内容\n", encoding="utf-8")
        for p in (secret, nested):
            subprocess.run(["git", "-C", str(self.repo), "add", "-f", str(p.relative_to(self.repo))],
                           check=True, capture_output=True, text=True)
        doc = json.loads(run("doctor", "--root", str(self.repo), "--json", check=False).stdout)
        item = [x for x in doc if x["item"] == "个人规则"]
        self.assertTrue(item, doc)
        self.assertEqual(item[0]["level"], "fail")
        self.assertIn("2 个文件被 git 跟踪", item[0]["detail"])


class TestLinksCommand(Base):
    def write(self, rel, text):
        p = self.repo / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")
        return p

    # spec: J-daily-12
    def test_links_reports_dead_and_exits_nonzero(self):
        self.write("docs/a.md",
                   "# A\n\n[ok](b.md)\n[bad](missing.md)\n\n```\n[in fenced block](nope.md)\n```\n\n"
                   "[web](https://example.com/x)\n[anchor](#top)\n")
        self.write("docs/b.md", "# B\n")
        r = run("links", "--root", str(self.repo), "--json", check=False)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        rep = json.loads(r.stdout)
        self.assertFalse(rep["ok"])
        self.assertEqual(rep["links"], 2)  # ok + bad；代码块、外链、锚点不算
        dead = {(x["file"], x["target"]) for x in rep["dead"]}
        self.assertIn(("docs/a.md", "missing.md"), dead)
        self.assertNotIn(("docs/a.md", "nope.md"), dead)

        self.write("docs/missing.md", "# 补上\n")
        r = run("links", "--root", str(self.repo), "--json")
        self.assertEqual(r.returncode, 0)
        rep = json.loads(r.stdout)
        self.assertTrue(rep["ok"])
        self.assertEqual(rep["dead"], [])

    # spec: J-daily-12
    def test_links_paths_limit_and_missing_path(self):
        self.write("docs/a.md", "[ok](b.md)\n")
        self.write("docs/b.md", "# B\n")
        self.write("notes/c.md", "[bad](gone.md)\n")
        r = run("links", "--root", str(self.repo), "--paths", "docs", "--json")
        self.assertEqual(r.returncode, 0)
        self.assertEqual(json.loads(r.stdout)["files"], 2)
        r = run("links", "--root", str(self.repo), "--paths", "notes/c.md", "--json", check=False)
        self.assertEqual(r.returncode, 1)
        self.assertEqual(json.loads(r.stdout)["dead"][0]["target"], "gone.md")
        r = run("links", "--root", str(self.repo), "--paths", "不存在.md", check=False)
        self.assertEqual(r.returncode, 2)
        self.assertIn("路径不存在", r.stderr)

    # spec: J-daily-12
    def test_links_case_sensitive_and_installed_copy(self):
        self.write("docs/a.md", "[case](B.md)\n")
        self.write("docs/b.md", "# B\n")
        rep = json.loads(run("links", "--root", str(self.repo), "--json", check=False).stdout)
        self.assertEqual([(x["file"], x["target"]) for x in rep["dead"]], [("docs/a.md", "B.md")])
        self.install()
        eng = self.repo / ".harness" / "harness.py"
        rep2 = json.loads(run("links", "--root", str(self.repo), "--json", engine=eng, check=False).stdout)
        self.assertEqual(rep2["dead"], rep["dead"])


if __name__ == "__main__":
    unittest.main()
