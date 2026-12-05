# Opcodes: SETUP_WITH (3.9-3.10) / BEFORE_WITH (3.11-3.13) / LOAD_SPECIAL
# (3.14) — a `with` whose user-defined `__enter__` returns a field of the
# manager rather than the manager itself, so the taint reaches `x` only
# through that `__enter__`.
# Expected flow: line 14 (source) -> line 15 (sink).
class Manager:
    def __init__(self, value):
        self.value = value
    def __enter__(self):
        return self.value
    def __exit__(self, *exc):
        return False
def main():
    with Manager(source()) as x:
        sink(x)
