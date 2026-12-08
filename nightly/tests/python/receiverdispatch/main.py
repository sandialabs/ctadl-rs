# A method call goes to what its receiver says, not to every program function with
# the method's name. A library receiver (`os.path`, a string or dict, an instance of a
# program class whose `get` comes from its library base) reaches the library stub,
# so the sinks in Team.join and Box.get see only their clean calls. A program
# module reaches its own function, not Team.lookup, and binds no self. `self` also
# reaches a subclass override; a constructed instance reaches its own class's method
# only.
# Expected flows: line 62 -> line 45, line 67 -> line 67.
import os

from . import helper
from .helper import store


class Team:
    def join(self, x):
        sink(x)
        return x

    # A module function call passes no self, so its argument would land here.
    def lookup(self, k):
        sink(self)
        return k


class Box:
    def get(self, k):
        sink(k)
        return k


class Base:
    def run(self, x):
        return self.step(x)

    def step(self, x):
        return x

    def put(self, x):
        return x


class Child(Base):
    def step(self, x):
        sink(x)
        return x

    def put(self, x):
        sink(x)
        return x


def main():
    Team().join("clean")
    Team().lookup("clean")
    Box().get("clean")
    Child().put("clean")
    os.path.join(str(source()), "a")
    "-".join([str(source())])
    store.get(source())
    helper.lookup(source())
    Child().run(source())
    Base().put(source())
    # A module a local holds is loaded as a method, which passes it as self.
    from . import helper as local_helper

    sink(local_helper.lookup(source()))
    table = {"k": "v"}
    table.get(source())
