"""Compare actual loaded read commands to the original handlers, offline."""
import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
PREVIOUS = "6fa4579f55d7ef911501762386ede279a7e51329"
BASE = "6767fa47aec44e08aa0ec68e6ae804cde10c16f8"
HERE = Path(__file__).resolve().parent


def code(name, old):
    file = "crates/bird-cli/src/" + name
    if not old:
        return (ROOT / file).read_text()
    return subprocess.check_output(["git", "show", BASE + ":" + file], cwd=ROOT, text=True)


def part(source, first, last):
    i = source.index(first)
    return source[i:source.index(last, i)]


def stage(directory, old):
    directory.mkdir()
    text = code("main.rs", old)
    (directory / "domain.rs").write_text(code("domain.rs", old))
    if not old or BASE==PREVIOUS:
        (directory / "reads.rs").write_text(code("reads.rs", old))
    if not old:
        (directory / "options.rs").write_text(code("options.rs", False))
    # Keep the real argument definitions, handlers and print methods. Omit
    # all configuration, transport, login and write implementations.
    source = "use super::*;\nmod domain;\nuse domain::*;\n"
    source += part(text, "#[derive(Debug)]\nstruct CliError", "#[derive(Debug, Clone, Default, Deserialize)]")
    source += """
struct CliContext;
impl CliContext {
    fn read<T>(&self,_:&GlobalOptions,fetch:impl Fn(&TwitterClient)->CliResult<T>)->CliResult<(TwitterClient,T)> {
        event("session");
        if mode()==2 { let _=fetch(&TwitterClient); event("retry"); }
        fetch(&TwitterClient).map(|v|(TwitterClient,v))
    }
}
pub fn run(args:&[&str])->Result<(),(i32,String)>{
    let cli=Cli::try_parse_from(args).unwrap();
    let context=CliContext;
    dispatch(context,cli).map_err(|e|(e.code,e.message))
}
fn dispatch(context:CliContext,cli:Cli)->CliResult<()> {
    match cli.command {
"""
    if not old:
        source = source.replace("Cli::try_parse_from(args).unwrap()",
                                "options::parse(&args.iter().map(std::ffi::OsString::from).collect::<Vec<_>>()).expect(\"Blood command\")")
    if old and BASE!=PREVIOUS:
        arms = part(text, "        Commands::Likes {", "fn run_transport(")
        arms = re.sub(r"        Commands::QueryIds .*?\n", "", arms)
        source += arms.rstrip().removesuffix("}").rstrip().removesuffix("}") + '_=>panic!("read only"),}}\n'
        source += part(text, "fn run_likes(", "fn run_query_ids(")
        source += part(text, "fn run_home(", "fn print_current_user(")
    else:
        source += part(text, "        request => reads::execute", "fn run_transport(")
        source += "mod reads;\n"
        source += part(text, "#[derive(Debug, Clone, Copy, serde::Serialize)]\nstruct BookmarkArgs", "fn run_query_ids(")
        source += part(text, "#[derive(Debug, Default, Deserialize, PartialEq)]\nstruct ReadPlan",
                       "fn print_current_user(" if old else "fn display_panel(")
    source += part(text, "fn display_panel(", "fn load_media(")
    source += part(text, "fn to_pretty_json<", "fn env_u64(")
    if not old:
        source += "mod options;\n"
    (directory / "mod.rs").write_text(source)


def main():
    global BASE
    parser = argparse.ArgumentParser()
    parser.add_argument("--previous",action="store_true",help="Isolate parsing against 6fa4579")
    if parser.parse_args().previous:
        BASE=PREVIOUS
    with tempfile.TemporaryDirectory(prefix="bird-reads-") as temp:
        project = Path(temp).resolve()
        src = project / "src"
        src.mkdir()
        stage(src / "prior", True)
        stage(src / "current", False)
        (src / "main.rs").write_text((HERE / "commands.inc").read_text().replace("6767fa4",BASE[:7]))
        shutil.copy(ROOT / "Cargo.lock", project)
        import json
        (project / "Cargo.toml").write_text(f"""
[package]
name="bird-read-replay"
version="0.0.1"
edition="2024"
[dependencies]
bird-core={{path={json.dumps(str(ROOT / 'crates/bird-core'))},features=["blood"]}}
anyhow="1"
clap={{version="4",features=["derive"]}}
serde={{version="1",features=["derive"]}}
serde_json="1"

[profile.release]
lto="fat"
codegen-units=1
panic="abort"
""")
        env = dict(os.environ, CARGO_NET_OFFLINE="true")
        env.setdefault("CARGO_TARGET_DIR", str(ROOT / "target"))
        subprocess.run(["cargo","build","--offline","--release","-q"], cwd=project,env=env,check=True)
        exe = Path(env["CARGO_TARGET_DIR"]) / "release/bird-read-replay"
        opts = dict(PATH="/usr/bin:/bin",HOME=temp,TMPDIR=temp+"/",CFFIXED_USER_HOME=temp)
        sandbox = "(version 1)(allow default)(deny network*)(deny process-fork)(deny file-write*)"
        subprocess.run(["/usr/bin/sandbox-exec","-p",sandbox,exe], env=opts, cwd=project, check=True, timeout=90)


if __name__ == "__main__":
    main()
