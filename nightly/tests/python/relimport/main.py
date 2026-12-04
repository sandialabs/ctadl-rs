# Opcode: IMPORT_NAME with a level — relative imports in a package. `from . import
# helper` names this package (`relimport`) and reads its submodule `helper`; `from
# .m import passthrough` names `relimport.m`. A source reaches sink() through a
# function of each.
# Expected flows: line 11 -> line 11, line 12 -> line 12.
from . import helper
from .m import passthrough


def main():
    sink(helper.identity(source()))
    sink(passthrough(source()))
