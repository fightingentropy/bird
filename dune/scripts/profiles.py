"""Compile the trusted switch table into direct Blood initializers."""
import json
from pathlib import Path
import re
import sys


def literal(name):
    if not re.fullmatch(r"[A-Za-z0-9_]+", name):
        raise ValueError(f"invalid profile name or key {name!r}")
    return json.dumps(name)


def populate(flags, target, indent):
    for key, value in flags.items():
        if type(value) is not bool:
            raise ValueError(f"expected a boolean for {key!r}")
        print(f"{indent}{target}.insert({literal(key)},{json.dumps(value)})")


def main(path):
    table = json.loads(Path(path).read_bytes())
    print("""namespace bird

fn base_flags(name:str) -> std.Map<str,bool> {
    let fields=std.Map.new<str,bool>()""")
    for name, fields in table["profiles"].items():
        print(f"    if name=={literal(name)} {{")
        populate(fields, "fields", "        ")
        print("        return fields\n    }")
    print("""    fields
}

fn defaults() -> Overrides {
    let global=std.Map.new<str,bool>()
    let sets=std.Map.new<str,std.Map<str,bool>>()""")
    populate(table["defaults"]["global"], "global", "    ")
    for i, (name, flags) in enumerate(table["defaults"]["sets"].items()):
        print(f"    let row{i}=std.Map.new<str,bool>()")
        populate(flags, f"row{i}", "    ")
        print(f"    sets.insert({literal(name)},move row{i})")
    print("    Overrides{global,sets}\n}")


if __name__ == '__main__':
    main(sys.argv[1])
