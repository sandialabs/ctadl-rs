# a and b each bind their own global `data`: a.produce() taints a's, which main
# reads off the module; b.consume() sinks b's, which stays clean. c.put() stores
# through the class c imports, which main imports too. Expected flows: line 6 of
# a.py -> line 12, line 13 -> line 14; none to line 5 of b.py.
from . import a, b, c
from .a import Registry


def main():
    a.produce()
    b.consume()
    sink(a.data)
    c.put(source())
    sink(Registry.data)
