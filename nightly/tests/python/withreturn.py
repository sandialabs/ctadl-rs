# Opcodes: SETUP_WITH (3.9-3.10) / BEFORE_WITH (3.11-3.13) / LOAD_SPECIAL
# (3.14) — a `return` from inside a `with`. The value returned stays on the
# stack while `__exit__`, kept below it since the `with` began, is called, so
# it reaches the caller only if the stack holds that `__exit__`.
# Expected flow: line 14 (source) -> line 17 (sink).
class Manager:
    def __init__(self, value):
        self.value = value
    def __enter__(self):
        return self.value
    def __exit__(self, *exc):
        return False
def read():
    with Manager(source()) as x:
        return x
def main():
    sink(read())
