# Taint forwarded through positional varargs. source() is passed positionally
# into forward(*args), which splats the collected tuple into first(), returning
# the leading element to sink(). Exercises *args packing and unpacking.
# `[*args, x]` and `first(*args, x)` unpack args and add an element (LIST_EXTEND,
# 3.9+); args' elements must land in the list's elements, not as one nested
# element.
# Expected flows: line 17 (source) -> line 18; line 19 (source) -> lines 21, 22.
def first(x, *rest):
    return x


def forward(*args):
    return first(*args)


def main():
    got = forward(source(), "clean")
    sink(got)
    args = [source()]
    lst = [*args, "clean"]
    sink(lst)
    sink(first(*args, "clean"))
