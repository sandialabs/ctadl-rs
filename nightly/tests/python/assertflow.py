# Opcodes: LOAD_ASSERTION_ERROR (3.9-3.13) / LOAD_COMMON_CONSTANT (3.14) — a
# failing `assert` whose message is tainted. The message becomes the
# AssertionError's argument, which the handler binds to `e`.
# Expected flow: line 7 (source) -> line 9 (sink).
def main():
    try:
        assert False, source()
    except AssertionError as e:
        sink(e)
