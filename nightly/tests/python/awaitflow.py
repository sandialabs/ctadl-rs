# Taint returned by a coroutine and consumed through `await`. produce() returns
# a value derived from source(); main() awaits it and sinks the result.
async def produce():
    return source()


async def main():
    item = await produce()
    sink(item)
