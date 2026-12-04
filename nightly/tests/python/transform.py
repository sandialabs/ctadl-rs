# A computed value: len(str(s)) carries no marker, so the oracle cannot see
# its taint, while ctadl reports it. The sidecar lists that flow under `over`;
# the upper() flow keeps the marker and both sides see it.
def main():
    s = source()
    n = len(str(s))
    sink(n)
    sink(str(s).upper())
