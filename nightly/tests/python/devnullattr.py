# An attribute whose name contains "NULL", as `subprocess.DEVNULL`, is a plain
# load: it pushes no NULL or self slot for a following call. Expected flow:
# line 15 (source) -> line 10 (sink), through run's first parameter.
import subprocess


class Shell:
    def run(self, cmd, stdout=None):
        self.out = stdout
        sink(cmd)


def main():
    sh = Shell()
    sh.run(source(), stdout=subprocess.DEVNULL)
