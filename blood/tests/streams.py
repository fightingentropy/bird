"""Replay the original 895697e pagination loops. No HTTP code is linked."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
SRC = ROOT / "crates/bird-core/src"
REV = "895697ecf482ebbbc757dfadad17edd6345eb7ad"


def between(text, first, last):
    start = text.index(first)
    return text[start:text.index(last, start)]


def baselines(client):
    # Remove each transport invocation between its page-size decision and
    # the first line that consumes the parsed page. Keep the actual loops.
    loops = []
    for method, start, request, consume in [
        ("get_likes", "let page_size", "let variables", "pages_fetched += 1"),
        ("get_bookmarks", "let page_size", "let variables", "pages_fetched += 1"),
        ("get_bookmark_folder_timeline", "let page_size", "let page =", "let page_was_empty"),
        ("get_list_timeline", "let page_size", "let variables", "pages_fetched += 1"),
        ("get_users_page", "let unlimited", "let page =", "pages_fetched += 1"),
        ("search", "let page_size", "let page =", "pages_fetched += 1"),
        ("fetch_home_timeline", "let mut tweets", "let variables", "let mut added"),
        ("get_thread_like", "let mut seen", "let data =", "if root_id.is_none()"),
    ]:
        body = between(client, "fn " + method + "(", "\n    }")
        loop = between(body, start, "Ok(")
        # For threads the detail endpoint does not accept an amount.
        if method == "get_thread_like":
            page = "let (parsed, next_cursor) = pull(20,cursor.clone())?;\n"
            loop = loop.replace("let next_cursor = extract_cursor_from_instructions(instructions, \"Bottom\");", "")
        elif method == "fetch_home_timeline":
            page = "let (page_tweets,next_cursor)=pull(page_count,cursor.clone())?;\n"
        else:
            page = "let (batch,continuation)=pull(page_count,cursor.clone())?;\n"
            if method == "get_users_page":
                page += "let page=UsersPage{users:batch,next_cursor:continuation};\n"
            elif method == "search":
                page += "let page=TweetsPage{tweets:batch,next_cursor:continuation};\n"
            else:
                page += "let page=TimelinePage{tweets:batch,cursor:continuation};\n"
        loop = loop.replace(between(loop, request, consume), page)
        if method == "get_thread_like":
            loop = "let mut cursor=cursor;let replies_only=kind==Replies;\n" + loop
        end = "users" if method == "get_users_page" else "tweets"
        if method == "fetch_home_timeline":
            loop += "let next_cursor=None;"
        loops.append(f"{len(loops)} => {{ {loop} Ok(({end},next_cursor)) }}")
    return ",\n".join(loops)


def main():
    earlier = subprocess.check_output(
        ["git", "show", REV + ":crates/bird-core/src/client.rs"], cwd=ROOT, text=True)
    original = baselines(earlier)
    helpers = "\n".join(between(earlier, "fn " + m + "(", "\n}") + "\n}"
                        for m in ["tweet_id_sort_key", "bookmark_stop_cursor", "collect_user_tweets"])
    replay = (SRC/"pages/checks.rs").read_text()
    rows = between(replay, "#[derive(Clone", "impl Item for Row")
    cases = between(replay, "fn row(", "#[test]")
    cases = cases.replace("native: bool,", "native: bool, scenario:usize,")
    cases = cases.replace("blood::collect", "pages::collect").replace(
        "portable::collect(plan, &mut read)", "frozen(scenario,plan,&mut read)")
    # Home has no incoming or outgoing cursor, and no explicit page cap.
    cases = cases.replace("    (trace, page.map_err", """
    let page=if scenario==6 {page.map(|(items,_)|(items,None))}else{page};
    (trace, page.map_err""")
    driver = r"""
mod pages;
use pages::{Batch,Kind::{self,*},Plan};
use std::{thread,time::Duration};
mod types {
    pub(super) type TweetData=super::Row;
    pub(super) struct TwitterUser {pub id:String}
}
struct TweetsPage {tweets:Vec<Row>,next_cursor:Option<String>}
struct TimelinePage {tweets:Vec<Row>,cursor:Option<String>}
struct UsersPage {users:Vec<Row>,next_cursor:Option<String>}
fn frozen(scenario:usize,plan:Plan<'_>,mut read:impl FnMut(usize,Option<String>,usize)->Batch<Row>)->Batch<Row>{
    let Plan{count,cursor,max:max_pages,focus:tweet_id,kind,delay:page_delay}=plan;
    let mut calls=0usize;
    let mut pull=|n,c|{calls+=1;read(n,c,calls-1)};
    match scenario {
        ORIGINAL,
        8=>{let page=collect_user_tweets(count,cursor,max_pages,page_delay,|n,c|{
            let (tweets,next_cursor)=pull(n,c)?;
            Ok(TweetsPage{tweets,next_cursor})
        })?;Ok((page.tweets,page.next_cursor))},
        _=>unreachable!()
    }
}
fn main(){
    let user=types::TwitterUser{id:"fixture".to_owned()};
    assert_eq!(pages::Item::item_key(&user),"fixture");
    let mut passed=0;
    for (scenario,kind) in [Timeline,Bookmarks,Folder,Timeline,Users,Timeline,Timeline,Thread,UserPosts,Replies].into_iter().enumerate(){
        for seed in 0..48 {
            for count in [0,1,7,21,100,usize::MAX] {
                for cap in [None,Some(0),Some(1),Some(3),Some(14)] {
                    for resume in [false,true]{
                        if scenario==6 && (resume||cap.is_some()){continue;}
                        let which=if scenario==9{7}else{scenario};
                        let run=|native| replay(native,which,kind,count,cap,seed,resume);
                        assert_eq!(run(true),run(false),"method {scenario}, seed {seed}, count {count}, cap {cap:?}, resume {resume}");
                        passed+=1;
                    }
                }
            }
        }
    }
    println!("PASS {passed} complete request, output, cursor and error traces against 895697e");
}
"""
    # Match the compact synthetic fixture to the real client model field names.
    fixture = (rows + cases).replace("parent", "in_reply_to_status_id").replace("group", "conversation_id")
    source = fixture + helpers + driver.replace("ORIGINAL", original)
    if any(forbidden in source for forbidden in ["self.", "transport", "http", "cookie"]):
        raise ValueError("The extracted code must be independent of the service")
    with tempfile.TemporaryDirectory(prefix="bird-streams-") as folder:
        work = Path(folder)
        (work/"src/pages").mkdir(parents=True)
        (work/"src/main.rs").write_text(source)
        shutil.copyfile(SRC/"pages.rs", work/"src/pages.rs")
        shutil.copyfile(SRC/"pages/blood.rs", work/"src/pages/blood.rs")
        (work/"Cargo.toml").write_text('[package]\nname="stream-oracle"\nversion="0.1.0"\nedition="2024"\n[dependencies]\nanyhow="1"\n')
        subprocess.run(["bash", "blood/scripts/build.sh", "domain"], cwd=ROOT, check=True,
                       env={**os.environ, "BIRD_DOMAIN_OUT": str(work)})
        subprocess.run(["cargo", "rustc", "--quiet", "--offline", "--release", "--",
                        "--cfg", "bird_blood", "--check-cfg=cfg(bird_blood)",
                        "-L", "native="+str(work), "-l", "static=bird_pages"], cwd=work, check=True,
                       env={**os.environ, "CARGO_TARGET_DIR": str(work/"target")})
        subprocess.run([work/"target/release/stream-oracle"], cwd=work, check=True)


if __name__ == "__main__":
    main()
