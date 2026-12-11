#!/usr/bin/env bash
# 用法: bash scripts/verify-dmg.sh (--dmg <DMG> | --dir <挂载卷或夹具根>) --pack minimal|recommended [--version <版本>]
#       bash scripts/verify-dmg.sh --selftest
#
# 独立发布产物探针：只读 DMG 挂载卷（或已挂载/夹具目录）与包内 bundle-manifest.json，不依赖
# build-dmg.sh 的内存状态。release.sh 与 CI 调用同一份。
#   --dmg       挂载 DMG 后校验（hdiutil attach -nobrowse -readonly，结束自动 detach）。
#   --dir       直接校验已挂载的卷根或夹具目录（该目录下须恰有一个 .app）。
#   --pack      期望包型：minimal 断言无 models/、无 model-pack.json、无 bundle-manifest.json；
#               recommended 校验 model-pack.json 与 bundle-manifest.json，并逐文件核对路径/字节/sha256。
#   --version   与 .app 的 CFBundleShortVersionString 比对；省略则只要求非空。
#   --selftest  临时夹具目录 + hdiutil 生成的 fixture DMG 跑红/绿断言，不构建、不联网、不写 dist/。
#
# 两包共同校验：卷根恰有一个 .app；卷根有指向 /Applications 的快捷方式与非空《首次打开.txt》（正文与
#   assets/首次打开.txt 逐字一致）；assets/licenses/ 每份许可正文与 third-party-notices.html 非空；
#   卷内无任何 *.pkg（BlackHole 官方安装包不得再分发）。
# 退出码：0 通过；1 校验失败；2 用法错误/缺依赖。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
enter_root

FIRST_OPEN_SRC="$PTT_ROOT/assets/首次打开.txt"   # DMG 根目录说明文件的唯一源（REL-2/REL-4）

DMG=""
DIR=""
PACK=""
VERSION=""
SELFTEST=0
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --selftest) SELFTEST=1 ;;
    --dmg) shift; [ $# -gt 0 ] || usage_err "--dmg 需要参数"; DMG="$1" ;;
    --dir) shift; [ $# -gt 0 ] || usage_err "--dir 需要参数"; DIR="$1" ;;
    --pack) shift; [ $# -gt 0 ] || usage_err "--pack 需要参数"; PACK="$1" ;;
    --pack=*) PACK="${1#--pack=}" ;;
    --version) shift; [ $# -gt 0 ] || usage_err "--version 需要参数"; VERSION="$1" ;;
    --version=*) VERSION="${1#--version=}" ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done

need_cmd jq "brew install jq"
need_cmd shasum

# ---------------------------------------------------------------- selftest
selftest() {
  local T failures=0
  make_tmp_dir T
  st_ok() { printf '[selftest] ok: %s\n' "$*"; }
  st_fail() { printf '[selftest] FAIL: %s\n' "$*" >&2; failures=$((failures + 1)); }
  expect_ok() { local label="$1"; shift; if "$@" >/dev/null 2>&1; then st_ok "$label"; else st_fail "$label"; fi; }
  # 只认校验失败（1）：用法错误/崩溃（2 等）不能算「正确拒绝」。
  expect_fail() {
    local label="$1" rc=0
    shift
    "$@" >/dev/null 2>&1 || rc=$?
    if [ "$rc" -eq 1 ]; then st_ok "$label"; else st_fail "${label}（期望退出码 1，实际 ${rc}）"; fi
  }
  expect_rc() {
    local want="$1" label="$2" rc=0
    shift 2
    "$@" >/dev/null 2>&1 || rc=$?
    if [ "$rc" = "$want" ]; then st_ok "$label"; else st_fail "${label}（期望退出码 ${want}，实际 ${rc}）"; fi
  }

  # shellcheck disable=SC2329  # 经 expect_ok "$label" probe ... 间接调用
  probe() { bash "$PTT_SELF" "$@"; }
  copy_licenses() { # <licenses dir>
    local f
    mkdir -p "$1"
    for f in assets/licenses/*; do
      [ -f "$f" ] || continue
      cp "$f" "$1/"
    done
    printf '<html>第三方许可与署名</html>\n' > "$1/third-party-notices.html"
  }
  mk_app() { # <卷根> <版本>
    local app="$1/TongChuanXiang.app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleShortVersionString</key><string>$2</string>
</dict></plist>
EOF
    copy_licenses "$app/Contents/Resources/licenses"
  }
  mk_dmg_chrome() { # <卷根>：DMG 根目录的 /Applications 快捷方式与《首次打开.txt》
    ln -s /Applications "$1/Applications"
    cp "$FIRST_OPEN_SRC" "$1/首次打开.txt"
  }
  write_manifest() { # <Resources 根> <输出文件>
    local res="$1" out="$2" tmp rel bytes sha
    tmp="$out.tmp"
    : > "$tmp"
    ( cd "$res" && {
        [ -f model-pack.json ] && printf '%s\n' model-pack.json
        [ -d models ] && find models -type f
      } | LC_ALL=C sort ) | while IFS= read -r rel; do
      bytes="$(stat -f %z "$res/$rel")"
      sha="$(shasum -a 256 "$res/$rel" | awk '{print $1}')"
      printf '%s\t%s\t%s\n' "$rel" "$bytes" "$sha" >> "$tmp"
    done
    jq -Rn --arg pack recommended --arg root "Contents/Resources" '
      [inputs | split("\t") | {path: .[0], bytes: (.[1] | tonumber), sha256: .[2]}]
      | {schema_version: 2, pack: $pack, root: $root, files: .}' < "$tmp" > "$out"
    rm -f "$tmp"
  }
  mk_rec_vol() { # <卷根>
    mk_app "$1" 1.2.3
    mk_dmg_chrome "$1"
    local res="$1/TongChuanXiang.app/Contents/Resources"
    mkdir -p "$res/models/member-one" "$res/models/member-two"
    printf 'member one weights\n' > "$res/models/member-one/a.bin"
    printf 'member two weights\n' > "$res/models/member-two/b.bin"
    printf '{"pack":"recommended","schema_version":2}\n' > "$res/model-pack.json"
    write_manifest "$res" "$res/bundle-manifest.json"
  }
  mk_min_vol() { mk_app "$1" 1.2.3; mk_dmg_chrome "$1"; }

  # 0. 用法错误必须是 2，不能混进「校验失败」（expect_fail 只认 1）
  expect_rc 2 "未知参数退出码 2" probe --bogus

  # 1. 推荐包绿路径
  mk_rec_vol "$T/rec"
  expect_ok "推荐包（目录）通过" probe --dir "$T/rec" --pack recommended --version 1.2.3
  # 2. 最小包绿路径
  mk_min_vol "$T/min"
  expect_ok "最小包（目录）通过" probe --dir "$T/min" --pack minimal --version 1.2.3
  # 2b. REL-2：DMG 根目录必须有 /Applications 快捷方式与非空《首次打开.txt》，正文与仓库源一致
  mk_min_vol "$T/no-note"
  rm -f "$T/no-note/首次打开.txt"
  expect_fail "缺 首次打开.txt 被拒绝" probe --dir "$T/no-note" --pack minimal
  mk_min_vol "$T/empty-note"
  : > "$T/empty-note/首次打开.txt"
  expect_fail "首次打开.txt 为空被拒绝" probe --dir "$T/empty-note" --pack minimal
  mk_min_vol "$T/no-apps-link"
  rm -f "$T/no-apps-link/Applications"
  expect_fail "缺 Applications 快捷方式被拒绝" probe --dir "$T/no-apps-link" --pack minimal
  mk_min_vol "$T/wrong-apps-link"
  ln -sfn /tmp "$T/wrong-apps-link/Applications"
  expect_fail "Applications 快捷方式指向别处被拒绝" probe --dir "$T/wrong-apps-link" --pack minimal
  mk_min_vol "$T/wrong-note"
  printf '不是同一份说明\n' > "$T/wrong-note/首次打开.txt"
  expect_fail "首次打开.txt 与源文件不一致被拒绝" probe --dir "$T/wrong-note" --pack minimal
  # 3. 最小包不得带模型/标记/清单
  mkdir -p "$T/min/TongChuanXiang.app/Contents/Resources/models/x"
  expect_fail "最小包有 models/ 被拒绝" probe --dir "$T/min" --pack minimal
  rm -r "$T/min/TongChuanXiang.app/Contents/Resources/models"
  printf '{}\n' > "$T/min/TongChuanXiang.app/Contents/Resources/model-pack.json"
  expect_fail "最小包有包标记被拒绝" probe --dir "$T/min" --pack minimal
  rm -f "$T/min/TongChuanXiang.app/Contents/Resources/model-pack.json"
  printf '{}\n' > "$T/min/TongChuanXiang.app/Contents/Resources/bundle-manifest.json"
  expect_fail "最小包有暂存清单被拒绝" probe --dir "$T/min" --pack minimal
  rm -f "$T/min/TongChuanXiang.app/Contents/Resources/bundle-manifest.json"
  # 4. 推荐包逐项拒绝：同长度篡改、缺文件、清单外文件、缺成员、坏标记、坏版本、安装包
  mk_rec_vol "$T/bad"
  RES="$T/bad/TongChuanXiang.app/Contents/Resources"
  printf 'MEMBER ONE WEIGHTS\n' > "$RES/models/member-one/a.bin"
  expect_fail "同长度内容变更被 sha256 拒绝" probe --dir "$T/bad" --pack recommended
  mk_rec_vol "$T/bad2"
  rm -f "$T/bad2/TongChuanXiang.app/Contents/Resources/models/member-two/b.bin"
  expect_fail "清单内文件缺失被拒绝" probe --dir "$T/bad2" --pack recommended
  mk_rec_vol "$T/bad3"
  printf 'extra\n' > "$T/bad3/TongChuanXiang.app/Contents/Resources/models/member-one/extra.bin"
  expect_fail "清单外文件被拒绝" probe --dir "$T/bad3" --pack recommended
  mk_rec_vol "$T/bad4"
  rm -r "$T/bad4/TongChuanXiang.app/Contents/Resources/models/member-two"
  expect_fail "缺推荐成员目录被拒绝" probe --dir "$T/bad4" --pack recommended
  mk_rec_vol "$T/bad5"
  printf '{"pack":"minimal","schema_version":2}\n' > "$T/bad5/TongChuanXiang.app/Contents/Resources/model-pack.json"
  expect_fail "标记 pack 不是 recommended 被拒绝" probe --dir "$T/bad5" --pack recommended
  mk_rec_vol "$T/bad6"
  expect_fail "版本不一致被拒绝" probe --dir "$T/bad6" --pack recommended --version 9.9.9
  mk_rec_vol "$T/pkg"
  printf 'pkg\n' > "$T/pkg/BlackHole-2ch.pkg"
  expect_fail "卷内 *.pkg 被拒绝" probe --dir "$T/pkg" --pack recommended

  # 5. fixture DMG：真实挂载路径
  if command -v hdiutil >/dev/null 2>&1; then
    mk_rec_vol "$T/dmg-vol"
    if hdiutil create -volname Fixture -srcfolder "$T/dmg-vol" -ov -format UDZO "$T/fixture.dmg" >/dev/null 2>&1; then
      expect_ok "fixture DMG 挂载校验" probe --dmg "$T/fixture.dmg" --pack recommended --version 1.2.3
    else
      st_fail "创建 fixture DMG"
    fi
  else
    st_fail "缺 hdiutil，无法覆盖 fixture DMG"
  fi

  # 6. BH_ATTACH 附带路径已删除（只查代码面，spec 里的历史说明不算）
  bh_hits="$(grep -rn 'BH_ATTACH' scripts .github apps crates 2>/dev/null | grep -v 'scripts/verify-dmg.sh' || true)"
  if [ -n "$bh_hits" ]; then
    st_fail "仍存在 BH_ATTACH 代码路径"
  else
    st_ok "无 BH_ATTACH 代码路径"
  fi

  if [ "$failures" -eq 0 ]; then
    printf 'verify-dmg selftest OK\n'
    return 0
  fi
  printf 'verify-dmg selftest 失败 %s 项\n' "$failures" >&2
  return 1
}

if [ "$SELFTEST" = 1 ]; then
  selftest
  exit $?
fi

[ -n "$PACK" ] || usage_err "必须给 --pack minimal|recommended"
case "$PACK" in minimal|recommended) ;; *) usage_err "--pack 只能是 minimal、recommended（收到 ${PACK}）" ;; esac
if [ -n "$DMG" ] && [ -n "$DIR" ]; then usage_err "--dmg 与 --dir 只能给一个"; fi
if [ -z "$DMG" ] && [ -z "$DIR" ]; then usage_err "必须给 --dmg 或 --dir"; fi

MNT=""
# shellcheck disable=SC2329  # EXIT trap 间接调用
_verify_exit() {
  local rc=$?
  if [ -n "$MNT" ]; then
    hdiutil detach "$MNT" >/dev/null 2>&1 || hdiutil detach -force "$MNT" >/dev/null 2>&1 || true
    MNT=""
  fi
  trap '_ptt_exit' EXIT
  exit "$rc"
}
trap '_verify_exit' EXIT

if [ -n "$DMG" ]; then
  [ -f "$DMG" ] || die "DMG 不存在：$DMG"
  need_cmd hdiutil "macOS 自带 hdiutil"
  make_tmp_dir MNT
  hdiutil attach -nobrowse -readonly -mountpoint "$MNT" "$DMG" >/dev/null 2>&1 \
    || die "DMG 无法挂载（hdiutil attach 失败）：${DMG}。下一步：hdiutil verify ${DMG} 看镜像是否损坏。"
  ROOT_VOL="$MNT"
else
  [ -d "$DIR" ] || die "目录不存在：$DIR"
  ROOT_VOL="$DIR"
fi

fail=0
ok() { printf '[ok] %s\n' "$*"; }
bad() { printf '[FAIL] %s\n' "$*"; fail=1; }

# 1. 恰有一个 .app
APP=""
for a in "$ROOT_VOL"/*.app; do
  [ -d "$a" ] || continue
  if [ -n "$APP" ]; then
    bad "卷内有多个 .app（$(basename "$APP")、$(basename "$a")）"
    APP=""
    break
  fi
  APP="$a"
done
if [ -z "$APP" ]; then
  bad "卷内没有 .app（或不止一个）"
  printf 'verify-dmg: FAIL\n'
  exit 1
fi
ok "应用：$(basename "$APP")"
RES="$APP/Contents/Resources"

# 2. DMG 根目录：/Applications 快捷方式 + 非空《首次打开.txt》（REL-2）
APPS_LINK="$(readlink "$ROOT_VOL/Applications" 2>/dev/null || true)"
if [ "$APPS_LINK" = "/Applications" ]; then
  ok "DMG 含指向 /Applications 的快捷方式"
else
  bad "DMG 根目录缺指向 /Applications 的快捷方式（实际：${APPS_LINK:-无}）"
fi
FIRST_OPEN="$ROOT_VOL/首次打开.txt"
if [ ! -s "$FIRST_OPEN" ]; then
  bad "缺 首次打开.txt（或为空）"
elif [ ! -f "$FIRST_OPEN_SRC" ]; then
  bad "仓库缺说明源文件：${FIRST_OPEN_SRC}（无法比对 DMG 内正文）"
elif cmp -s "$FIRST_OPEN_SRC" "$FIRST_OPEN"; then
  ok "首次打开.txt 非空且与仓库源文件逐字一致"
else
  bad "首次打开.txt 与仓库源文件 ${FIRST_OPEN_SRC} 不一致"
fi

# 3. 许可文本 + notices
LIC_SRC="$PTT_ROOT/assets/licenses"
lic_missing=0
lic_count=0
for f in "$LIC_SRC"/*; do
  [ -f "$f" ] || continue
  case "$(basename "$f")" in .*) continue ;; esac
  lic_count=$((lic_count + 1))
  if [ ! -s "$RES/licenses/$(basename "$f")" ]; then
    bad "缺许可文本 Contents/Resources/licenses/$(basename "$f")（或为空）"
    lic_missing=1
  fi
done
if [ "$lic_missing" = 0 ]; then
  ok "许可文本 ${lic_count} 份齐全（Contents/Resources/licenses/）"
fi
if [ -s "$RES/licenses/third-party-notices.html" ]; then
  ok "third-party-notices.html 非空"
else
  bad "缺 third-party-notices.html（或为空）"
fi

# 4. 版本
PLIST="$APP/Contents/Info.plist"
PLIST_VER="$(plutil -extract CFBundleShortVersionString raw -o - "$PLIST" 2>/dev/null || true)"
if [ -n "$VERSION" ]; then
  if [ "$PLIST_VER" = "$VERSION" ]; then
    ok "Info.plist 版本：${PLIST_VER}"
  else
    bad "Info.plist 版本“${PLIST_VER}”与期望“${VERSION}”不一致"
  fi
elif [ -n "$PLIST_VER" ]; then
  ok "Info.plist 版本：${PLIST_VER}（未给 --version，不比对）"
else
  bad "Info.plist 缺 CFBundleShortVersionString"
fi

# 5. 无第三方安装器（acceptance 15）
PKG_HIT="$(find "$ROOT_VOL" -iname '*.pkg' -print -quit 2>/dev/null || true)"
if [ -z "$PKG_HIT" ]; then
  ok "卷内无 *.pkg（含 BlackHole 官方安装包）"
else
  bad "卷内出现第三方安装包：${PKG_HIT}"
fi

# 6. 包型断言
if [ "$PACK" = "minimal" ]; then
  if [ ! -e "$RES/models" ]; then ok "最小包无 Contents/Resources/models"; else bad "最小包不应有 Contents/Resources/models"; fi
  if [ ! -e "$RES/model-pack.json" ]; then ok "最小包无 model-pack.json"; else bad "最小包不应有 model-pack.json"; fi
  if [ ! -e "$RES/bundle-manifest.json" ]; then ok "最小包无 bundle-manifest.json"; else bad "最小包不应有 bundle-manifest.json"; fi
else
  MARKER="$RES/model-pack.json"
  if [ -f "$MARKER" ] \
    && jq -e '.pack == "recommended" and .schema_version == 2' "$MARKER" >/dev/null 2>&1; then
    ok "model-pack.json：recommended / schema_version 2"
  else
    bad "model-pack.json 缺失或不是 {pack:recommended,schema_version:2}"
  fi

  MANIFEST="$RES/bundle-manifest.json"
  if [ ! -f "$MANIFEST" ]; then
    bad "推荐包缺 Contents/Resources/bundle-manifest.json"
  elif ! jq -e '
      .schema_version == 2 and .pack == "recommended" and .root == "Contents/Resources"
      and (.files | type == "array") and ((.files | length) > 0)
      and ((.files | length) == ([.files[].path] | unique | length))
    ' "$MANIFEST" >/dev/null 2>&1; then
    bad "bundle-manifest.json 结构/字段不符（schema_version=2、pack=recommended、路径不重复）"
  else
    listed=0
    members_file=""
    make_tmp_file members_file
    while IFS="$(printf '\t')" read -r rel bytes sha; do
      [ -n "$rel" ] || continue
      listed=$((listed + 1))
      case "$rel" in
        model-pack.json|models/*) ;;
        *) bad "bundle-manifest.json 含模型载荷之外的路径：${rel}"; continue ;;
      esac
      case "$rel" in /*|*..*) bad "bundle-manifest.json 含非法路径：${rel}"; continue ;; esac
      [ -f "$RES/$rel" ] || { bad "清单列出的文件不存在：${rel}"; continue; }
      [ "$(stat -f %z "$RES/$rel")" = "$bytes" ] || { bad "字节数不符：${rel}"; continue; }
      got="$(shasum -a 256 "$RES/$rel" | awk '{print $1}')"
      [ "$got" = "$sha" ] || { bad "sha256 不符：${rel}"; continue; }
      case "$rel" in models/*) printf '%s\n' "$rel" | cut -d/ -f2 >> "$members_file" ;; esac
    done < <(jq -r '.files[] | [.path, (.bytes | tostring), .sha256] | @tsv' "$MANIFEST")
    if [ "$listed" -gt 0 ]; then
      ok "bundle-manifest.json 逐文件校验（${listed} 个文件：路径/字节/sha256）"
    else
      bad "bundle-manifest.json 没有文件"
    fi

    # 双向一致：实际载荷不得多、不得少
    actual=""
    make_tmp_file actual
    ( cd "$RES" && {
        [ -f model-pack.json ] && printf '%s\n' model-pack.json
        [ -d models ] && find models -type f
      } | LC_ALL=C sort ) > "$actual"
    if diff -u <(jq -r '.files[].path' "$MANIFEST" | LC_ALL=C sort) "$actual" >/dev/null 2>&1; then
      ok "清单与实际模型载荷双向一致"
    else
      bad "清单与实际模型载荷不一致（多列/漏列）"
    fi

    # 成员目录逐个存在（成员名只来自清单，不读计划槽位）
    member_count=0
    member_bad=0
    while IFS= read -r m; do
      [ -n "$m" ] || continue
      member_count=$((member_count + 1))
      [ -d "$RES/models/$m" ] && [ -n "$(find "$RES/models/$m" -type f -print -quit)" ] \
        || { bad "推荐成员目录缺失或为空：models/${m}"; member_bad=1; }
    done <<EOF
$(LC_ALL=C sort -u "$members_file")
EOF
    if [ "$member_count" -gt 0 ] && [ "$member_bad" = 0 ]; then
      ok "推荐成员 ${member_count} 个：$(LC_ALL=C sort -u "$members_file" | tr '\n' ' ')"
    else
      bad "推荐成员目录校验失败"
    fi
  fi
fi
if [ "$fail" = 0 ]; then
  printf 'verify-dmg: OK\n'
  exit 0
fi
printf 'verify-dmg: FAIL\n'
exit 1
