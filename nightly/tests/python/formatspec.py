# Opcodes: FORMAT_WITH_SPEC (3.13+), FORMAT_VALUE with its spec flag (<=3.12) —
# an f-string field with a format spec, literal (`f"{t:>10}"`) or computed
# (`f"{t:{width}}"`). Both pop the spec and the value and push the formatted
# value, which carries the value's taint to sink().
# Expected flows: line 8 (source) -> lines 11 and 12 (sinks).
def main():
    width = 10
    t = source()
    out = f"{t:{width}}"
    lit = f"{t:>10}"
    sink(out)
    sink(lit)
