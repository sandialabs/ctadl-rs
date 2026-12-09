# A sink reached only when `flag` is set. main() alone never runs line 7, so
# the sidecar drives both branches; without the second driver the flow ctadl
# reports there would be unwitnessed.
def main(flag=False):
    x = source()
    if flag:
        sink(x)
    sink("clean")
