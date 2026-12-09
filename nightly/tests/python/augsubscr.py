# Augmented assignment to a subscript: `xs[0] += [source()]` reads xs[0], adds
# a list holding the tainted value and stores the sum back into xs[0]. Before
# 3.11 the read copies the container and the index with DUP_TOP_TWO, and the
# add is INPLACE_ADD.
# Expected flow: line 8 (source) -> line 9 (sink).
def main():
    xs = [[]]
    xs[0] += [source()]
    sink(xs[0][0])
