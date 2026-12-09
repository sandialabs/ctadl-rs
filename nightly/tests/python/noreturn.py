# `sys.exit` never returns: a flow before it is real, and a flow past it, in its
# function or in a caller, is false.
import sys


def stop(x):
    sink(x)
    sys.exit(0)
    sink(x)


def main():
    x = source()
    stop(x)
    sink(x)
