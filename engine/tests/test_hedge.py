import asyncio

from freefall.brain.hedge import hedged


def gen_factory(delays):
    calls = []

    def make():
        i = len(calls)
        calls.append(i)

        async def g():
            await asyncio.sleep(delays[i])
            for line in (f"a{i}", f"b{i}"):
                yield line

        return g()

    return make, calls


async def collect(make, delay):
    return [c async for c in hedged(make, delay)]


def test_fast_first_request_sends_no_backup():
    make, calls = gen_factory([0.01, 0.01])
    assert asyncio.run(collect(make, 0.2)) == ["a0", "b0"] and calls == [0]


def test_slow_first_request_loses_to_backup():
    make, calls = gen_factory([1.0, 0.01])
    assert asyncio.run(collect(make, 0.05)) == ["a1", "b1"] and calls == [0, 1]


def test_backup_off():
    make, calls = gen_factory([0.1])
    assert asyncio.run(collect(make, 0)) == ["a0", "b0"]
