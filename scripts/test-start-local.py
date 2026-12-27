"""Offline check of how start-local.py reads .env."""
import sys
from importlib.util import module_from_spec, spec_from_file_location
from pathlib import Path

sys.dont_write_bytecode = True
spec = spec_from_file_location("start_local", Path(__file__).with_name("start-local.py"))
start = module_from_spec(spec)
spec.loader.exec_module(start)

NAME = "ORBIT_WORKER_TOKEN"
for lines, value in [
    ([], ""),
    (["# ORBIT_WORKER_TOKEN=orbit_wk_a"], ""),
    (["ORBIT_WORKER_TOKEN=\n"], ""),
    (['ORBIT_WORKER_TOKEN=""\n'], ""),
    (["ORBIT_WORKER_TOKEN= # issue one\n"], ""),
    (["ORBIT_WORKER_TOKEN=orbit_wk_a\n"], "orbit_wk_a"),
    (["export ORBIT_WORKER_TOKEN='orbit_wk_a'\n"], "orbit_wk_a"),
    (["ORBIT_WORKER_TOKEN=\n", "ORBIT_WORKER_TOKEN=orbit_wk_b\n"], "orbit_wk_b"),
    (["ORBIT_WORKER_TOKEN=orbit_wk_a\n", "ORBIT_WORKER_TOKEN=\n"], ""),
]:
    assert start.setting(lines, NAME) == value, lines
print("start-local.py reads the worker token as Compose does")
