# Opcodes: CALL_FUNCTION_EX — a call with splatted `*args` as the argument of
# another call. Before 3.11 no NULL sits below the splat call's callable, so
# the outer callee `sink` is right below it.
# Expected flow: line 8 (source) -> line 9 (sink).
def first(x, *rest):
    return x
def main():
    args = [source()]
    sink(first(*args))
