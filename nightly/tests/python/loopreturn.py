# Taint returned from inside a `for` loop. first() returns source() on its
# first iteration, and main() passes the result to sink(). Before 3.11 the
# return moves the value beneath the loop's iterator with ROT_TWO and pops the
# iterator, so the returned value is the tainted one, not the iterator.
# Expected flow: line 8 (source) -> line 13 (sink).
def first(xs):
    for x in xs:
        return source()
    return None


def main():
    sink(first([1]))
