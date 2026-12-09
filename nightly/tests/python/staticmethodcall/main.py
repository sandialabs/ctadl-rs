# A `@staticmethod` called through its class or an instance binds no self:
# `Repo.pick(a, b)` binds `a` and `b`, not the class and `a`. That holds for a
# class defined here, for one brought in by `from`-import, and for a call with
# keywords (a plain attribute load before 3.11).
# Expected flows: line 18 -> line 18, line 19 -> line 19, line 21 -> line 4 of
# helper.py, line 23 -> line 23; none from line 20, 22 or 24.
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
    sink(Repo.pick(a="a", b=source()))
    sink(Repo.pick(a=source(), b="b"))
