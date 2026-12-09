#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# base 叶子仓独立门禁（ADR-0032 P4）。
# 只判本仓可独立判定的面：TOML/JSON 可解析、必需件在位、分层名册与目录对得上、
# 追踪面无本机绝对路径、本仓两个 Rust 工程可编译。
# 跨仓判据（契约消费者、文档链接、模块依赖）留在伞仓聚合门。
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")/.." && pwd)" || {
  echo "ERROR: 无法定位 base 仓根" >&2
  exit 1
}
fail=0

if ! command -v python3 >/dev/null 2>&1; then
  echo "FAIL  base 叶门禁需要 python3（tomllib 3.11+）" >&2
  exit 1
fi

if python3 - "$root" <<'PY'
import json
import pathlib
import sys
import tomllib

root = pathlib.Path(sys.argv[1])
bad = []
for path in sorted(root.rglob("*.toml")):
    try:
        tomllib.loads(path.read_text(encoding="utf-8"))
    except Exception as exc:  # noqa: BLE001 —— 门禁要指出任意解析错误
        bad.append(f"{path.relative_to(root)}: {exc}")
for path in sorted(root.rglob("*.json")):
    try:
        json.loads(path.read_text(encoding="utf-8"))
    except Exception as exc:  # noqa: BLE001
        bad.append(f"{path.relative_to(root)}: {exc}")

required = (
    "README.md",
    "layers.toml",
    "runtime/Cargo.toml",
    "runtime/Cargo.lock",
    "ota/rr3-ota-ctl/Cargo.toml",
)
for rel in required:
    path = root / rel
    if not path.is_file() or path.stat().st_size == 0:
        bad.append(f"缺少或为空: {rel}")

# 分层名册 → 目录：runtime/<层>/<crate>/Cargo.toml 必须存在，否则名册与实物脱节。
try:
    layers = tomllib.loads((root / "layers.toml").read_text(encoding="utf-8")).get("layers", {})
    if not layers:
        bad.append("layers.toml 无 [layers] 段")
    for layer, crates in layers.items():
        for crate in crates:
            if not (root / "runtime" / layer / crate / "Cargo.toml").is_file():
                bad.append(f"layers.toml 列了 {layer}/{crate}，但 runtime/{layer}/{crate}/Cargo.toml 不存在")
except Exception as exc:  # noqa: BLE001 —— 缺件已在上面点名
    bad.append(f"layers.toml 读取失败: {exc}")

if bad:
    print("\n".join(f"  {item}" for item in bad))
    sys.exit(1)
print("PASS  base 仓 TOML/JSON 可解析，必需件在位，分层名册与目录一致")
PY
then
  :
else
  echo "FAIL  base 仓结构与语法"
  fail=1
fi

if git -C "$root" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  if git -C "$root" grep -IE -n -e '/Users/[A-Za-z0-9._-]+/' -e 'C:\\Users\\' -- . >/dev/null 2>&1; then
    echo "FAIL  base 仓追踪面含本机绝对路径"
    fail=1
  else
    echo "PASS  base 仓追踪面无本机绝对路径"
  fi

  # 仓面卫生：拆叶后伞仓 ⑬ 只看得见伞仓自己的索引，这三条由本仓自审。
  hy_bad=0
  hy_out="$(git -C "$root" ls-files | grep -E '(^|/)(target|build|node_modules)/' | head -5)"
  if [ -n "$hy_out" ]; then
    echo "FAIL  base 仓追踪面含构建目录（target/build/node_modules）:"
    printf '%s\n' "$hy_out"
    hy_bad=1
  fi
  hy_out="$(git -C "$root" status --porcelain --untracked-files=normal -- '*.rs' '*.toml' '*.py' '*.html' '*.sh' | grep '^??' | head -5)"
  if [ -n "$hy_out" ]; then
    echo "FAIL  base 仓源码未入册（度量/构建会漏）:"
    printf '%s\n' "$hy_out"
    hy_bad=1
  fi
  hy_out="$(git -C "$root" -c core.quotepath=false ls-files '*.sh' | while IFS= read -r f; do
    LC_ALL=C awk -v F="$f" '
      { line=$0; sub(/^[ \t]+/,"",line); if (line ~ /^#/) next }
      match($0, /\$[A-Za-z_][A-Za-z0-9_]*/) {
        nxt = substr($0, RSTART+RLENGTH, 1);
        if (nxt != "" && nxt !~ /^[ -~]$/) print F ": " $0;
      }' "$root/$f" 2>/dev/null
  done | head -5)"
  if [ -n "$hy_out" ]; then
    echo "FAIL  base 仓 shell 变量展开后紧跟非 ASCII（bash 3.2 下 unbound，须写 \${name}）:"
    printf '%s\n' "$hy_out"
    hy_bad=1
  fi
  if [ "$hy_bad" -eq 0 ]; then
    echo "PASS  base 仓面卫生（无构建目录/无未入册源码/无展开截断）"
  else
    fail=1
  fi
else
  echo "FAIL  base 仓不在 git 工作树内（门禁拒绝在无法核对的面放行）"
  fail=1
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "FAIL  base 叶门禁需要 cargo（runtime 与 ota 两个 Rust 工程）" >&2
  fail=1
else
  if ( cd "$root/runtime" && cargo check --locked -q --all-targets --workspace ); then
    echo "PASS  rock3-base/runtime workspace 编译"
  else
    echo "FAIL  rock3-base/runtime workspace 编译"
    fail=1
  fi
  if ( cd "$root/ota/rr3-ota-ctl" && cargo check --locked -q --all-targets ); then
    echo "PASS  rock3-base/ota/rr3-ota-ctl 编译"
  else
    echo "FAIL  rock3-base/ota/rr3-ota-ctl 编译"
    fail=1
  fi
fi

if [ "$fail" -eq 0 ]; then
  echo "PASS  base 叶子仓独立门禁通过"
else
  echo "FAIL  base 叶子仓独立门禁存在失败项" >&2
fi
exit "$fail"
