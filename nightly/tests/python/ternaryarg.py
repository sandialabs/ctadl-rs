# A conditional expression passed straight to a call: the chosen value is on the
# operand stack when the two branches join, so each sink must see the branch
# that holds `x`, whichever branch comes first in the bytecode. The last line
# keeps CPython from copying the join into each branch.
def main(flag=False):
    x = source()
    sink(x if flag else "clean")
    sink("clean" if flag else x)
    sink("done")
