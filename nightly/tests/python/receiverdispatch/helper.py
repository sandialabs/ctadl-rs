from collections import OrderedDict


def lookup(k):
    return k


class Store(OrderedDict):
    """A program class on a library base, with no `get` of its own."""


store = Store()
