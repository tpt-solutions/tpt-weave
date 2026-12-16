"""Cross-language check of the generated C ABI (spec2 Phase 21.7, Python leg).

Loads the pilot cdylib with ctypes and calls the functions declared in
tpt_weave_exports.h. Build the library first:

    cargo build -p tpt-weave-ffi-pilot

Then run:

    python examples/ffi-pilot/tests/abi_check.py

Exits non-zero on the first failed assertion.
"""

import ctypes
import os
import sys

STATUS = {0: "OK", 1: "ERR_TOKEN", 2: "ERR_DENIED", 3: "ERR_PRE",
          4: "ERR_POST", 5: "ERR_INPUT", 6: "ERR_HANDLER",
          7: "ERR_UNKNOWN_EXPORT", 8: "ERR_INTERNAL"}
OK, ERR_TOKEN, ERR_DENIED, ERR_PRE = 0, 1, 2, 3


class TpttStrataBuffer(ctypes.Structure):
    _fields_ = [("ptr", ctypes.POINTER(ctypes.c_uint8)), ("len", ctypes.c_size_t)]


def library_path() -> str:
    if os.environ.get("PILOT_DLL"):
        return os.environ["PILOT_DLL"]
    here = os.path.dirname(os.path.abspath(__file__))
    target = os.path.join(here, "..", "..", "..", "target", "debug")
    if sys.platform.startswith("win"):
        name = "tpt_weave_ffi_pilot.dll"
    elif sys.platform == "darwin":
        name = "libtpt_weave_ffi_pilot.dylib"
    else:
        name = "libtpt_weave_ffi_pilot.so"
    return os.path.normpath(os.path.join(target, name))


def declare(lib: ctypes.CDLL) -> None:
    u8p = ctypes.POINTER(ctypes.c_uint8)
    lib.pilot_issue_token.argtypes = [u8p, ctypes.c_size_t, u8p, ctypes.c_size_t,
                                      u8p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
    lib.pilot_issue_token.restype = ctypes.c_int32
    lib.tpt_geo_load_cog.argtypes = [u8p, ctypes.c_size_t, u8p, ctypes.c_size_t,
                                     ctypes.POINTER(TpttStrataBuffer)]
    lib.tpt_geo_load_cog.restype = ctypes.c_int32
    lib.tpt_math_checksum.argtypes = [u8p, ctypes.c_size_t, u8p, ctypes.c_size_t,
                                      ctypes.POINTER(ctypes.c_uint32)]
    lib.tpt_math_checksum.restype = ctypes.c_int32
    lib.tpt_solver_clamp_step.argtypes = [u8p, ctypes.c_size_t, ctypes.c_double,
                                          ctypes.c_double, ctypes.c_double,
                                          ctypes.POINTER(ctypes.c_double)]
    lib.tpt_solver_clamp_step.restype = ctypes.c_int32


def buf(data: bytes):
    """Pointer + length for a byte string (a borrowed view, no copy in Python)."""
    array = (ctypes.c_uint8 * len(data)).from_buffer_copy(data)
    return ctypes.cast(array, ctypes.POINTER(ctypes.c_uint8)), len(data), array


def issue(lib, subject: str, grants: str) -> bytes:
    s_ptr, s_len, _s = buf(subject.encode())
    g_ptr, g_len, _g = buf(grants.encode())
    out = (ctypes.c_uint8 * 128)()
    out_len = ctypes.c_size_t(0)
    code = lib.pilot_issue_token(s_ptr, s_len, g_ptr, g_len, out, 128, ctypes.byref(out_len))
    assert code == OK, f"issue failed: {STATUS.get(code, code)}"
    return bytes(out[: out_len.value])


def check(name: str, condition: bool, detail: str = "") -> None:
    print(("ok   " if condition else "FAIL ") + name + (f" ({detail})" if detail and not condition else ""))
    if not condition:
        sys.exit(1)


def main() -> None:
    lib = ctypes.CDLL(library_path())
    declare(lib)

    geo_token = issue(lib, "python-test", "geo:load_cog,solver:clamp_step")
    math_token = issue(lib, "python-test", "math:checksum")
    t_ptr, t_len, _t = buf(geo_token)

    # geo::load_cog: success returns a zero-copy view of the producer's bytes.
    path = b"satellite.tif"
    p_ptr, p_len, _p = buf(path)
    out = TpttStrataBuffer()
    code = lib.tpt_geo_load_cog(t_ptr, t_len, p_ptr, p_len, ctypes.byref(out))
    viewed = ctypes.string_at(out.ptr, out.len) if out.len else b""
    check("geo_load_cog returns OK", code == OK, STATUS.get(code, code))
    check("geo_load_cog view contents", viewed == b"COG!", repr(viewed))

    # requires = path.is_valid(): an empty path is rejected before the body runs.
    e_ptr, e_len, _e = buf(b"")
    code = lib.tpt_geo_load_cog(t_ptr, t_len, e_ptr, e_len, ctypes.byref(out))
    check("empty path -> ERR_PRE", code == ERR_PRE, STATUS.get(code, code))

    # Capability: a token without geo:load_cog is denied.
    m_ptr, m_len, _m = buf(math_token)
    code = lib.tpt_geo_load_cog(m_ptr, m_len, p_ptr, p_len, ctypes.byref(out))
    check("token without capability -> ERR_DENIED", code == ERR_DENIED, STATUS.get(code, code))

    # Unknown token fails closed.
    b_ptr, b_len, _b = buf(b"wt_forged")
    code = lib.tpt_geo_load_cog(b_ptr, b_len, p_ptr, p_len, ctypes.byref(out))
    check("forged token -> ERR_TOKEN", code == ERR_TOKEN, STATUS.get(code, code))

    # math::checksum: Adler-32 of "Wikipedia" is 0x11E60398.
    data = b"Wikipedia"
    d_ptr, d_len, _d = buf(data)
    checksum = ctypes.c_uint32(0)
    code = lib.tpt_math_checksum(m_ptr, m_len, d_ptr, d_len, ctypes.byref(checksum))
    check("checksum returns OK", code == OK, STATUS.get(code, code))
    check("checksum value", checksum.value == 0x11E60398, hex(checksum.value))

    # solver::clamp_step: contracts on scalars, including a binding comparison.
    s_token = issue(lib, "python-test", "solver:clamp_step")
    st_ptr, st_len, _st = buf(s_token)
    result = ctypes.c_double(0.0)
    code = lib.tpt_solver_clamp_step(st_ptr, st_len, 5.0, 0.0, 2.0, ctypes.byref(result))
    check("clamp_step inside bounds", code == OK and result.value == 2.0, f"{result.value}")
    code = lib.tpt_solver_clamp_step(st_ptr, st_len, 5.0, 0.0, 5000.0, ctypes.byref(result))
    check("clamp_step max over 1000 -> ERR_PRE", code == ERR_PRE, STATUS.get(code, code))

    print("all C ABI checks passed")


if __name__ == "__main__":
    main()
