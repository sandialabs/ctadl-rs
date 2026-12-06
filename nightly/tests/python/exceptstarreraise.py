# Opcodes: PREP_RERAISE_STAR (3.11) / CALL_INTRINSIC_2 (3.12+) — an
# `except*` that does not match the raised exception re-raises it, as an
# exception group, to the enclosing `except*`, which binds and sinks it.
# Expected flow: line 8 (source) -> line 12 (sink).
def main():
    try:
        try:
            raise ValueError(source())
        except* TypeError:
            pass
    except* ValueError as eg:
        sink(eg)
