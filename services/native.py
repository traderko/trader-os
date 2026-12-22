# services/native.py
#
# 🦀 Rust 계산 모듈(traderos_rs) 불러오기 - rust/native 를 릴리스 때 Windows 에서 빌드한 native/traderos_rs.pyd
#   - 없거나 못 불러오면 None → 각 기능은 원래 Python 계산 그대로
#   - 처음 쓸 때 Python 결과와 같은지 한 번 맞춰 보고, 다르면 Rust 를 끄고 Python 으로 (로그에 남김)
#   지금 Rust 로 하는 것: 원웨이 다리 찾기 (services/oneway.py legs)

import os
import sys

_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
_mod = None
_tried = False
_ok: dict[str, bool] = {}
STATUS = {"loaded": False, "why": "아직 안 불러옴", "version": None}


def rs():
    """traderos_rs 모듈 또는 None"""
    global _mod, _tried
    if _tried:
        return _mod
    _tried = True
    d = os.path.join(_ROOT, "native")
    if os.path.isdir(d) and d not in sys.path:
        sys.path.insert(0, d)
    try:
        import traderos_rs  # type: ignore
        _mod = traderos_rs
        STATUS.update(loaded=True, why="", version=traderos_rs.version())
        print(f"[native] 🦀 traderos_rs {traderos_rs.version()} 불러옴")
    except Exception as e:
        _mod = None
        STATUS.update(loaded=False, why=f"{type(e).__name__}: {e}"[:200])
    return _mod


def checked(name: str, py_fn, rs_fn, sample_args) -> bool:
    """name 기능을 Rust 로 해도 되는지 - 처음 한 번 sample_args 로 Python · Rust 결과를 비교"""
    if name in _ok:
        return _ok[name]
    try:
        same = all(py_fn(*a) == rs_fn(*a) for a in sample_args)
    except Exception as e:
        print(f"[native] {name} Rust 시험 실패 → Python 으로: {e}")
        same = False
    if not same:
        print(f"[native] {name} Rust 결과가 Python 과 달라서 Python 으로 계산")
    _ok[name] = same
    STATUS.setdefault("uses", {})[name] = "Rust" if same else "Python (결과 다름)"
    return same
