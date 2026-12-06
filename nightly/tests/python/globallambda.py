# Taint through a lambda held in a module global, as in DSVW. FETCH is bound by
# unpacking a four-element tuple (a BUILD_TUPLE/UNPACK_SEQUENCE pair; two or
# three elements compile to SWAP instead) to a lambda that passes its argument
# to sink(); main() calls it through the global name, so the flow exists only
# if that call reaches the lambda.
HOST, PORT, FETCH, CLEAN = "127.0.0.1", 8000, lambda url: sink(url), lambda value: value


def main():
    FETCH(source())
