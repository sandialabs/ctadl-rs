# Opcodes: CALL_FUNCTION_KW (3.9-3.10) / KW_NAMES + CALL (3.11-3.12) / CALL_KW
# (3.13+) — calls that pass keyword arguments. CALL_KW keeps its keyword-names
# tuple on the stack above the arguments, so the callable, and the receiver of
# a method call, sit one slot deeper than for CALL.
# Expected flows: line 18 (source) -> line 18 (sink), a module attribute call
# (LOAD_ATTR + PUSH_NULL on 3.14); line 19 (source) -> line 21 (sink), through
# the receiver of a method call.
import mod

mod.sink = sink
MODE = "fast"
class Box:
    def __init__(self, v):
        self.data = v
    def get(self, default=None):
        return self.data
def main():
    mod.sink(source(), mode=MODE)
    box = Box(source())
    got = box.get(default=MODE)
    sink(got)
