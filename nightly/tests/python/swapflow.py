# A tuple swap moves the tainted value from `a` to `b`. The swap loads both
# locals before it stores either, so the second store must get the value its
# local held before the first store overwrote it.
# Expected flow: line 6 (source) -> line 9 (sink); none to line 10.
def main():
    a = source()
    b = "clean"
    a, b = b, a
    sink(b)
    sink(a)
