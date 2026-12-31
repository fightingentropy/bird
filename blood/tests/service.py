"""End-to-end Blood service tests with a recording adapter and synthetic responses."""
import json
import os
import sys
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import urlsplit, parse_qs

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "dist/bird-service-fixture"
NATIVE = ROOT / "dist/bird-service"
USER = {"rest_id":"71", "__typename":"User", "legacy":{"screen_name":"example", "name":"Name", "followers_count":9}}
ACCOUNT = {"user_id":"71","screen_name":"example","name":"Name"}
PROFILE = {"data":{"user":{"result":USER}}}
CHECKS = 0


def invoke(args, *replies, code=0, release=False, files=None, env=None, stdin=None):
    global CHECKS
    with tempfile.TemporaryDirectory(prefix="bird-replay-") as folder:
        path = Path(folder).resolve()
        fixture = NATIVE if release else BIN
        for i, item in enumerate(replies):
            status, value = item if isinstance(item, tuple) else (200, item)
            data = value if isinstance(value, str) else json.dumps(value, ensure_ascii=False)
            (path/f"reply-{i}").write_text(f"{status}\n{data}")
        for name, data in (files or {}).items():
            (path/name).parent.mkdir(parents=True,exist_ok=True)
            (path/name).write_bytes(data)
        rules = ('(version 1)(allow default)(deny network*)(deny file-write*)(deny process-fork)'
                 f'(allow file-write* (subpath "{path}"))')
        sandbox = ["/usr/bin/sandbox-exec", "-p", rules] if sys.platform == "darwin" else []
        result = subprocess.run([*sandbox, fixture, *args],
            text=True,capture_output=True,cwd=path,input=stdin,timeout=20,
            env=dict(HOME=str(path),AUTH_TOKEN="synthetic-auth",CT0="synthetic-csrf",**(env or {})))
        assert result.returncode == code, (args, result.returncode, result.stderr[-400:], result.stdout[:300])
        assert all(val not in result.stdout + result.stderr for val in ("synthetic-auth", "synthetic-csrf"))
        trace = [line.split(" ",2) for line in result.stderr.splitlines() if line.startswith(("GET ","POST "))]
        assert len(trace)==len(replies), (args, len(trace),len(replies))
        CHECKS += 1
        return result.stdout, trace


def post(id="101", parent=None, raw=False):
    v = {"rest_id":id, "core":{"user_results":{"result":USER}},
         "legacy":{"full_text":"text "+id, "created_at":"Fri Nov 12 12:03:05 +0000 2021",
                   "reply_count":2, "favorite_count":4, "conversation_id_str":"101"}}
    if parent:
        v["legacy"]["in_reply_to_status_id_str"] = parent
    return v if raw else {"tweet_results":{"result":v}}


def timeline(path,*items,cursor=None):
    entries=[{"content":{"itemContent":item}} for item in items]
    if cursor is not None:
        entries.append({"content":{"cursorType":"Bottom","value":cursor}})
    result={"instructions":[{"entries":entries}]}
    for name in reversed(path.split("/")):
        result={name:result}
    return {"data":result}


def main():
    for release in (True,False):
        assert "Usage" in invoke(["--help"],release=release)[0]
        assert invoke(["--version"],release=release)[0].strip()=="bird "+(ROOT.parent/"VERSION").read_text().strip()
        assert "Bookmarks" not in invoke(["help","bookmarks"],release=release)[0]
        transport = json.loads(invoke(["transport","--json"],release=release)[0])
        assert transport["backend"] == "libcurl"
        assert transport["platform"] == ("macos-native" if sys.platform == "darwin" else "linux-native")
        assert "[REDACTED]" in invoke(["check"],release=release)[0]
        invoke(["--credentials-stdin","check"],release=release,stdin="{}",code=1)
        invoke(["bookmarks","--max-pages","2"],code=1,release=release)
        invoke(["--timeout=invalid","home"],code=2,release=release)
        invoke(["home","-n0"],code=1,release=release)
    assert "[REDACTED]" in invoke(["--credentials-stdin","check"],release=True,
        stdin='{"authToken":"synthetic-auth","ct0":"synthetic-csrf"}')[0]

    assert "[REDACTED]" in invoke(["check","--credentials-fd=0"],release=True,
        stdin='{"auth_token":"synthetic-auth","ct0":"synthetic-csrf"}')[0]
    for item in ['{"auth_token":"a","authToken":"b","ct0":"c"}',
                 '{"auth_token":"a","auth_token":"b","ct0":"c"}',
                 '{"authToken":"a","ct0":"test","unknown":true}',
                 '{"authToken":"a","ct0":"test"}'+" "*16384]:
        invoke(["check","--credentials-stdin"],code=1,release=True,stdin=item)
    # Exercise each help path and invalid options before any network dispatch.
    commands = ("check transport whoami tweet reply unbookmark follow unfollow likes following followers "
                "about bookmarks lists list-timeline news trending query-ids home read replies thread "
                "search mentions user-tweets")
    for command in commands.split():
        help_text = invoke(["help", command])[0]
        assert help_text and help_text == invoke([command, "--help"])[0], command
        assert "--cookie-" not in help_text and "--chrome-profile" not in help_text
    for args in (["--bad"], ["help","unknown"], ["read"], ["tweet"], ["reply","1"],
                 ["--credentials-stdin","--credentials-fd=2","check"]):
        invoke(args,code=2)
    home="home/home_timeline_urt"
    detail="threaded_conversation_with_injections_v2"
    account="user/result/timeline/timeline"
    marks="bookmark_timeline_v2/timeline"
    search="search_by_raw_query/search_timeline/timeline"
    row=post("101",raw=True)
    row["quoted_status_result"]={"result":post("102",raw=True)}
    row["legacy"]["extended_entities"]={"media":[{"type":"video","media_url_https":"cover",
        "video_info":{"variants":[{"content_type":"video/mp4","bitrate":1,"url":"low"},
                                  {"content_type":"video/mp4","bitrate":9,"url":"high"}]}}]}
    row["note_tweet"]={"note_tweet_results":{"result":{"text":"Title 🍐"}}}
    payload=timeline(home,{"tweet_results":{"result":row}})
    out,trace=invoke(["home","--json-full","--following","-n1"],payload)
    item=json.loads(out)[0]
    assert item["raw"]==row and item["text"]=="Title 🍐"
    assert item["quotedTweet"]["id"]=="102" and item["media"][0]["videoUrl"]=="high"
    assert "HomeLatestTimeline" in trace[0][1]
    assert "Title 🍐" in invoke(["home"],payload)[0]
    row["article"]={"article_results":{"result":{"title":"Article","body":{"items":[{"text":"A"},{"text":"B"}]}}}}
    article=json.loads(invoke(["home","--json"],timeline(home,{"tweet_results":{"result":row}}))[0])[0]
    assert article["text"]=="Article\n\nA\n\nB"
    for args,path,setup in [
        (["home"],home,[]),(["likes"],account,[ACCOUNT]),(["bookmarks"],marks,[]),
        (["bookmarks","--folder-id","12345"],"bookmark_collection_timeline/timeline",[]),
        (["list-timeline","12345"],"list/tweets_timeline/timeline",[]),
        (["user-tweets","example"],account,[PROFILE]),(["mentions"],search,[ACCOUNT]),
        (["mentions","-u","@example"],search,[]),(["search","雪 test & a=b"],search,[])]:
        out,trace=invoke([*args,"--json"],*setup,timeline(path,post(),post()))
        assert len(json.loads(out))==1
        if path==search:
            method,url,body=trace[-1]
            params=parse_qs(urlsplit(url).query)
            assert method=="POST" and json.loads(body)["queryId"] in url
            assert json.loads(params["variables"][0])["rawQuery"]==("雪 test & a=b" if args[0]=="search" else "@example")
    paged, trace=invoke(["bookmarks","--all","--max-pages","2","--json"],timeline(marks,post(),cursor="abc"),
                        timeline(marks,post(),post("102"),cursor="next"))
    assert [t["id"] for t in json.loads(paged)["tweets"]]==["101","102"]
    assert json.loads(paged)["nextCursor"]=="next" and "abc" in trace[-1][1]
    invoke(["bookmarks","--json"],timeline(marks),code=1)
    for cmd in [["read","101"],["101"],["https://x.com/example/status/101"]]:
        assert json.loads(invoke([*cmd,"--json"],timeline(detail,post()))[0])["id"]=="101"
    thread=timeline(detail,post("103","102"),post("102","101"),post())
    assert [t["id"] for t in json.loads(invoke(["thread","101","--json"],thread)[0])]==["101","102","103"]
    assert [t["id"] for t in json.loads(invoke(["replies","101","--json"],thread)[0])]==["102"]
    for op in ("following","followers"):
        page=timeline(account,{"user_results":{"result":USER}})
        assert json.loads(invoke([op,"--json"],ACCOUNT,page)[0])[0]["followersCount"]==9
    lists=timeline(account,{"list":{"id_str":"12345","name":"One","mode":"Private","user_results":{"result":USER}}})
    assert json.loads(invoke(["lists","--json"],ACCOUNT,lists)[0])[0]["owner"]["id"]=="71"
    news=timeline("timeline/timeline",{"name":"Headline","is_ai_trend":True})
    assert json.loads(invoke(["news","-n1","--json","--ai-only"],news)[0])[0]["headline"]=="Headline"
    about={"data":{"user_result_by_screen_name":{"result":{"about_profile":{"account_based_in":"Earth"}}}}}
    assert json.loads(invoke(["about","example","--json"],about)[0])["accountBasedIn"]=="Earth"
    invoke(["home","--json"],(429,{}),code=1)
    invoke(["home","--json"],"bad json",code=1)
    invoke(["home","--json"],{"errors":[{"message":"invalid"}]},code=1)
    invoke(["bookmarks","--json"],(404,{}),timeline(marks,post()))
    assert "user_id: 71" in invoke(["whoami"],ACCOUNT)[0]
    created={"data":{"create_tweet":{"tweet_results":{"result":{"rest_id":"1234"}}}}}
    for args in (["tweet","sample"],["reply","101","sample"]):
        out,trace=invoke(args,created)
        assert "1234" in out and trace[0][0]=="POST"
        sent=json.loads(trace[0][-1])["variables"]
        assert sent["tweet_text"]=="sample" and ("reply" in sent)==(args[0]=="reply")
        invoke(args,(500,{}),code=1)
        invoke(args,{"errors":[{"code":226}]},code=1)
        invoke(args,"malformed",code=1)
    result={"data":{"tweet_bookmark_delete":"Done"}}
    out,trace=invoke(["unbookmark","101","101","102"],result,result)
    assert len(trace)==2 and "102" in out
    invoke(["unbookmark","101","oops"],code=1)
    for op,action in (("follow","create"),("unfollow","destroy")):
        out,trace=invoke([op,"@example"],PROFILE,{"id_str":"71"})
        assert f"/friendships/{action}.json" in trace[-1][1] and trace[-1][2]=="user_id=71&skip_status=true"
        invoke([op,"71"],(403,{}),code=1)
    img=["tweet","photo","--media","photo.png","--alt","text"]
    uploads={"photo.png":b"x"*(5242880+1)}
    init={"media_id_string":"1234"}
    done={"processing_info":{"state":"succeeded"}}
    out,trace=invoke(img,init,"","",done,"",created,files=uploads)
    assert trace[0][2].startswith("command=INIT") and trace[3][2]=="command=FINALIZE&media_id=1234"
    assert json.loads(trace[4][2])["alt_text"]=={"text":"text"}
    assert json.loads(trace[5][2])["variables"]["media"]["media_entities"][0]["media_id"]=="1234"
    invoke(img,init,"","",{"processing_info":{"state":"pending","check_after_secs":9999}},files=uploads,code=1)
    invoke(img,code=1)
    invoke(["tweet","invalid","--media","clip.mp4","--media","photo.png"],code=1,files={"clip.mp4":b"x","photo.png":b"y"})
    assert not json.loads(invoke(["query-ids","--json"])[0])["cached"]
    script='https://abs.twimg.com/responsive-web/client-web/entry.abc.js'
    page=f'<html><script src="{script}"></script></html>'
    bundle='e.exports={queryId:"newid1234567",operationName:"HomeTimeline",operationType:"query"};'
    fresh=json.loads(invoke(["query-ids","--fresh","--json"],page,bundle)[0])
    assert fresh["cached"] and fresh["isFresh"] and fresh["ids"]["HomeTimeline"]=="newid1234567",fresh
    assert fresh["discovery"]["bundles"]==["entry.abc.js"]
    invoke(["query-ids","--fresh","--json"],page,"unrelated",code=1)
    thread=timeline(detail,post("103","102"),post("102","101"),post())
    out,trace=invoke(["bookmarks","--json","--author-chain","--thread-meta","--sort-chronological"],
                     timeline(marks,post()),thread)
    chain=json.loads(out)
    assert [item["id"] for item in chain]==["101","102","103"]
    assert [item["threadPosition"] for item in chain]==["root","middle","end"]
    assert chain[0]["hasSelfReplies"] and chain[2]["threadRootId"]=="101"
    out,trace=invoke(["bookmarks","--json","--include-parent"],timeline(marks,post("102","101")),thread)
    assert [item["id"] for item in json.loads(out)]==["101","102"]
    news=timeline("timeline/timeline",{"title":"News item","social_context":{"text":"News · 2 hours ago · 4.2K posts"}})
    out,trace=invoke(["trending","--with-tweets","-n1","--json"],news,timeline(search,post()))
    story=json.loads(out)[0]
    assert story["tweets"][0]["id"]=="101" and story["postCount"]==4200 and story["timeAgo"]=="2 hours ago",story
    out,trace=invoke(["news","--with-tweets","-n1"],news,timeline(search,post()))
    assert "Related tweets:" in out and "@example: text 101" in out
    user=b"{ /* quoteDepth:9 */ quoteDepth:0, timeoutMs:1234, }"
    files={".config/bird/config.json5":user,".birdrc.json5":b'{"quoteDepth":1}'}
    assert "quotedTweet" not in json.loads(invoke(["home","--json"],payload,files=files)[0])[0]
    assert "quotedTweet" in json.loads(invoke(["home","--trust-project-config","--json"],payload,files=files)[0])[0]
    assert "quotedTweet" not in json.loads(invoke(["home","--trust-project-config","--quote-depth=0","--json"],payload,files=files)[0])[0]
    assert "quotedTweet" not in json.loads(invoke(["home","--json"],payload,env={"BIRD_QUOTE_DEPTH":"0"})[0])[0]
    invoke(["home","--cookie-source","safari"],code=1)
    print(f"Passed {CHECKS} offline Blood service invocations")


if __name__=="__main__":
    main()
