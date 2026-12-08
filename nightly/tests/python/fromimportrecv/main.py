# A method call on a name bound by `from m import name`. CPython 3.11+ compiles
# `box.echo(x)` on such a name as a plain attribute load and a call with no self
# (it cannot tell a module from an object), and <=3.10 loads it as a method. Either
# way `box` is the call's receiver, so echo's `x` is source() and keep stores it
# on `box`.
# Expected flows: line 11 -> line 11, line 12 -> line 13.
from .helper import box


def main():
    sink(box.echo(source()))
    box.keep(source())
    sink(box.kept)
