# A plain call f(...) goes to what the module binds f to, not to every program
# function named f: a def, an import, or else a builtin, whose library stub carries
# its argument to its result. So the sinks in Team's methods see no taint.
# Expected flows: line 33 -> line 33, line 34 -> line 34, line 35 -> line 35.
from .helper import lookup


class Team:
    def lookup(self, k):
        sink(self)
        return k

    def len(self):
        sink(self)
        return 0

    def fetch(self, x):
        sink(self)
        return x


class Box:
    def str(self):
        return "clean"


def fetch(x):
    return x


def main():
    len([source()])
    sink(str(source()))
    sink(lookup(source()))
    sink(fetch(source()))
