# Field sensitivity: `p.a` is tainted and `p.b` is not, so only sink(p.a)
# reports a flow.
class Pair:
    def __init__(self):
        self.a = None
        self.b = "clean"


def main():
    p = Pair()
    p.a = source()
    sink(p.b)
    sink(p.a)
