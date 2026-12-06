# Opcodes: LIST_EXTEND (3.9+) — a list display or call that unpacks `*args`
# and adds a further element. The unpacked elements must land in the list's
# elements, not as one nested element. Before 3.12, `f(*args, x)` also passes
# the list through LIST_TO_TUPLE.
# Expected flows: line 11 (source) -> line 13 and line 14 (sinks).
def first(x, *rest):
    return x


def main():
    args = [source()]
    lst = [*args, "clean"]
    sink(lst)
    sink(first(*args, "clean"))
