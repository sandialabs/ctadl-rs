# A list holding a tainted element and a clean one. ctadl does not tell list
# elements apart, so it reports sink(items[0]), which a run never taints; the
# sidecar lists the flow under `over`.
def main():
    items = ["clean", source()]
    sink(items[0])
