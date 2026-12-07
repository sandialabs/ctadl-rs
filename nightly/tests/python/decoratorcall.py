# A decorator that is itself a call's result, as `@app.route("/x")`: the
# decorator is called with the function, and the function is not called. The
# tainted path reaches the decorator, never handler's parameter, and handler
# is called with a clean value; there is no flow.
class Route:
    def __init__(self, path):
        self.path = path

    def __call__(self, fn):
        return fn


def route(path):
    return Route(path)


@route(source())
def handler(x):
    sink(x)


def main():
    handler("clean")
