# A `@staticmethod` called through its class or an instance binds no self:
# `Repo.pick(a, b)` binds `a` and `b`, not the class and `a`. That holds for a
# class defined here and for one brought in by `from`-import.
# Expected flows: line 17 -> line 17, line 18 -> line 18, line 20 -> line 4 of
# helper.py; none from line 19 or 21.
from .helper import Store


class Repo:
    @staticmethod
    def pick(a, b):
        return b


def main():
    r = Repo()
    sink(Repo.pick("a", source()))
    sink(r.pick("a", source()))
    sink(Repo.pick(source(), "b"))
    Store.save("conn", source())
    Store.save(source(), "name")
