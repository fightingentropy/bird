// A local stand-in for x.com, api.x.com and abs.twimg.com, for scripts/bench/run.sh.
//
// bird reaches it through TWITTER_PROXY: this process answers CONNECT for any host and
// terminates TLS itself, so no request leaves the machine. All bodies are synthetic but
// sized like the real ones (see `fixtures`), and are generated from a fixed seed so every
// run serves the same bytes.
//
//   node mock-x.mjs --port 41200 --work DIR [--rtt MS]
//
// Controls, on the same port:
//   GET /stats                      requests seen since the last /reset
//   GET /reset                      forget them, and every /fail
//   GET /fail?path=TEXT&status=503  answer paths containing TEXT with that status
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { createSecureServer } from "node:http2";
import { join } from "node:path";
import { Duplex } from "node:stream";
import { brotliCompressSync, constants } from "node:zlib";

const args = process.argv.slice(2);
const option = (name, fallback) => {
  const at = args.indexOf(`--${name}`);
  return at === -1 ? fallback : args[at + 1];
};
const port = Number(option("port", "41200"));
const work = option("work", ".");
/** Simulated network round trip, applied to every byte in both directions. */
const rtt = Number(option("rtt", "0"));

const HOSTS = ["x.com", "api.x.com", "twitter.com", "api.twitter.com", "abs.twimg.com"];

function certificates() {
  const file = (name) => join(work, name);
  mkdirSync(work, { recursive: true });
  if (!existsSync(file("leaf.pem"))) {
    const openssl = (...argv) => execFileSync("/usr/bin/openssl", argv, { stdio: "ignore" });
    const key = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
      "-pkeyopt", "ec_param_enc:named_curve", "-sha256", "-nodes"];
    openssl("req", "-x509", ...key, "-days", "30", "-subj", "/CN=bird bench CA",
      "-keyout", file("ca.key"), "-out", file("ca.pem"));
    openssl("req", ...key, "-subj", "/CN=x.com",
      "-keyout", file("leaf.key"), "-out", file("leaf.csr"));
    writeFileSync(file("leaf.ext"), `subjectAltName=${HOSTS.map((host) => `DNS:${host}`).join(",")}\n`);
    openssl("x509", "-req", "-in", file("leaf.csr"), "-CA", file("ca.pem"), "-CAkey", file("ca.key"),
      "-CAcreateserial", "-sha256", "-days", "30", "-extfile", file("leaf.ext"), "-out", file("leaf.pem"));
    // The system bundle plus the bench CA, so loading trust roots costs what it normally does.
    writeFileSync(file("bench-roots.pem"),
      Buffer.concat([readFileSync("/etc/ssl/cert.pem"), readFileSync(file("ca.pem"))]));
  }
  return { key: readFileSync(file("leaf.key")), cert: readFileSync(file("leaf.pem")) };
}

// --- fixtures -----------------------------------------------------------------------

let seed = 1;
const random = () => {
  seed = (seed * 1103515245 + 12345) % 2147483648;
  return seed / 2147483648;
};
const pick = (values) => values[Math.floor(random() * values.length)];
const chars = (alphabet, length) => Array.from({ length }, () => pick(alphabet)).join("");
const id = () => `19${chars("0123456789", 17)}`;
const WORDS = ("the of launch orbit café naïve über data signal 東京 update report model ship builds " +
  "today thread quote reading faster slower measure market coffee garden river 🚀 window engine").split(" ");
const sentence = (words) => Array.from({ length: words }, () => pick(WORDS)).join(" ");

const user = (n) => ({
  __typename: "User", id: `VXNlcjo${n}`, rest_id: String(1000 + n), affiliates_highlighted_label: {},
  avatar: { image_url: `https://pbs.twimg.com/profile_images/${n}/a_normal.jpg` },
  core: { created_at: "Sat Dec 14 04:35:55 +0000 2013", name: `User ${n} ${pick(WORDS)}`, screen_name: `user_${n}` },
  dm_permissions: { can_dm: true }, has_graduated_access: true, is_blue_verified: n % 2 === 0,
  legacy: {
    default_profile: true, default_profile_image: false, description: sentence(24),
    entities: { description: { urls: [] }, url: { urls: [{ display_url: "example.com", expanded_url: "https://example.com", url: "https://t.co/abc", indices: [0, 23] }] } },
    fast_followers_count: 0, favourites_count: 12034, followers_count: 100000 + n, friends_count: 300 + n,
    has_custom_timelines: true, is_translator: false, listed_count: 900, media_count: 1200,
    name: `User ${n}`, screen_name: `user_${n}`, normal_followers_count: 100000 + n, pinned_tweet_ids_str: [id()],
    possibly_sensitive: false, profile_banner_url: `https://pbs.twimg.com/profile_banners/${n}/1`,
    profile_image_url_https: `https://pbs.twimg.com/profile_images/${n}/a_normal.jpg`,
    profile_interstitial_type: "", statuses_count: 5000, translator_type: "none", withheld_in_countries: [],
  },
  location: { location: "Somewhere" }, media_permissions: { can_media_tag: true }, privacy: { protected: false },
  professional: { rest_id: id(), professional_type: "Creator", category: [{ id: 713, name: "Science", icon_name: "IconBriefcaseStroke" }] },
  super_follow_eligible: false, super_followed_by: false, tipjar_settings: {}, verification: { verified: false },
});

const media = (video) => {
  const media_key = `3_${id()}`;
  const size = (w, h, resize) => ({ h, w, resize });
  return {
    display_url: "pic.x.com/abcdef", expanded_url: "https://x.com/u/status/1/photo/1", id_str: id(), indices: [100, 123],
    media_key, media_url_https: `https://pbs.twimg.com/media/${chars("abcdefghijk", 15)}.jpg`,
    type: video ? "video" : "photo", url: "https://t.co/abcdefghij",
    ext_media_availability: { status: "Available" },
    features: { large: { faces: [] }, medium: { faces: [] }, small: { faces: [] }, orig: { faces: [] } },
    sizes: { large: size(2048, 1152, "fit"), medium: size(1200, 675, "fit"), small: size(680, 383, "fit"), thumb: size(150, 150, "crop") },
    original_info: { height: 1152, width: 2048, focus_rects: Array.from({ length: 5 }, (_, n) => ({ x: n, y: 0, w: 2048, h: 1147 })) },
    ...(video && {
      video_info: {
        aspect_ratio: [16, 9], duration_millis: 45000,
        variants: [
          { content_type: "application/x-mpegURL", url: `https://video.twimg.com/ext/${media_key}/pl/a.m3u8?tag=12` },
          ...[256000, 832000, 2176000, 10368000].map((bitrate) => ({ bitrate, content_type: "video/mp4", url: `https://video.twimg.com/ext/${media_key}/vid/avc1/${bitrate}/a.mp4?tag=12` })),
        ],
      },
    }),
  };
};

const tweet = (n, tweetId, conversation, depth = 0) => {
  const items = n % 3 === 0 ? [media(n % 2 === 0)] : [];
  const text = sentence(20 + (n % 25));
  return {
    __typename: "Tweet", rest_id: tweetId, core: { user_results: { result: user(n % 40) } }, unmention_data: {},
    edit_control: { edit_tweet_ids: [tweetId], editable_until_msecs: "1766348155000", is_edit_eligible: true, edits_remaining: "5" },
    is_translatable: false, views: { count: String(10000 * (n + 1)), state: "EnabledWithCount" },
    source: '<a href="http://twitter.com/download/iphone" rel="nofollow">Twitter for iPhone</a>',
    grok_analysis_button: true,
    ...(n % 5 === 0 && { note_tweet: { is_expandable: true, note_tweet_results: { result: { id: `Tm90${n}`, text: `${text} ${sentence(120)}`, entity_set: { hashtags: [], symbols: [], urls: [], user_mentions: [] }, richtext: { richtext_tags: [] }, media: { inline_media: [] } } } } }),
    ...(n % 6 === 0 && depth === 0 && { quoted_status_result: { result: tweet(n + 7, id(), conversation, 1) } }),
    legacy: {
      bookmark_count: 11 * n, bookmarked: false, created_at: `Sun Dec 21 1${n % 10}:35:55 +0000 2026`,
      conversation_control: { policy: "Community", conversation_owner_results: { result: { __typename: "User", core: { screen_name: `user_${n % 40}` } } } },
      conversation_id_str: conversation ?? tweetId, display_text_range: [0, 270],
      ...(conversation && conversation !== tweetId && { in_reply_to_status_id_str: conversation, in_reply_to_screen_name: "user_0", in_reply_to_user_id_str: "1000" }),
      entities: { hashtags: [{ indices: [1, 4], text: "tag" }], media: items, symbols: [], timestamps: [], urls: [{ display_url: "example.com/a", expanded_url: "https://example.com/a", url: "https://t.co/xyz", indices: [20, 43] }], user_mentions: [{ id_str: "12", name: "Somebody", screen_name: "somebody", indices: [3, 12] }] },
      ...(items.length && { extended_entities: { media: items } }),
      favorite_count: 1000 + n, favorited: false, full_text: text, is_quote_status: n % 6 === 0, lang: "en",
      possibly_sensitive: false, quote_count: n, reply_count: 10 + n, retweet_count: 40 + n, retweeted: false,
      user_id_str: String(1000 + (n % 40)), id_str: tweetId,
    },
  };
};

const entry = (result) => ({
  entryId: `tweet-${result.rest_id}`, sortIndex: result.rest_id,
  content: {
    entryType: "TimelineTimelineItem", __typename: "TimelineTimelineItem",
    itemContent: { itemType: "TimelineTweet", __typename: "TimelineTweet", tweet_results: { result }, tweetDisplayType: "Tweet" },
    clientEventInfo: { component: "suggest_ranked_organic_tweet", element: "tweet", details: { timelinesDetails: { injectionType: "RankedOrganicTweet", controllerData: chars("ABCDEFabcdef0123456789", 120) } } },
  },
});
const cursorEntry = (value) => ({ entryId: `cursor-bottom-${value}`, sortIndex: "1", content: { entryType: "TimelineTimelineCursor", __typename: "TimelineTimelineCursor", value, cursorType: "Bottom" } });
const instructions = (start, count, conversation) => [
  { type: "TimelineClearCache" },
  { type: "TimelineAddEntries", entries: [
    ...Array.from({ length: count }, (_, n) => entry(tweet(start + n, n === 0 && conversation ? conversation : id(), conversation))),
    cursorEntry(`page-${start / count + 1}`),
  ] },
];

const OPERATIONS = ["CreateTweet", "CreateRetweet", "DeleteRetweet", "FavoriteTweet", "UnfavoriteTweet", "CreateBookmark",
  "DeleteBookmark", "TweetDetail", "SearchTimeline", "UserArticlesTweets", "UserTweets", "Following", "Followers", "Likes",
  "ListLatestTweetsTimeline", "ListByRestId", "HomeTimeline", "HomeLatestTimeline", "ExploreSidebar", "ExplorePage", "TrendHistory"];
const FLAGS = Array.from({ length: 40 }, (_, n) => `responsive_web_flag_${n}_enabled`);
const operationJs = (name) =>
  `${Math.floor(random() * 99999)}:e=>{e.exports={queryId:"${chars("abcdefghijkABCDEFGH0123456789_-", 22)}",operationName:"${name}",operationType:"query",metadata:{features:[${FLAGS.map((flag) => `"${flag}"`).join(",")}],fieldToggles:["withArticlePlainText"]}}},`;
const TOKENS = ["function(e,t,n){", "return ", "e.exports=", "Object.defineProperty(t,\"__esModule\",{value:!0}),", "const a=n(12345),", "void 0===e?", "r.jsx(o.Z,{style:i.root,children:", "})", "},", "l().bd9c8f94,", "\"aria-label\":s,", "=>{let{user:t}=e;", "Math.max(0,n-1);", "n.d(t,{Z:()=>u});"];
const js = (bytes) => { let out = ""; while (out.length < bytes) out += pick(TOKENS) + chars("abcdefghijklmnop", 3); return out; };

function assets() {
  const files = new Map();
  const add = (name, body) => files.set(`/responsive-web/client-web/${name}`, body);
  const known = OPERATIONS.map(operationJs), other = Array.from({ length: 380 }, (_, n) => operationJs(`OtherOperation${n}`));
  const definitions = other.flatMap((text, n) => (n % 18 === 0 && known.length ? [text, known.pop()] : [text])).concat(known);
  add("vendor.aaaaaaaa.js", js(900_000));
  add("en.bbbbbbbb.js", js(300_000));
  add("main.cccccccc.js", js(1_200_000) + definitions.join("") + js(600_000));
  add("ondemand.s.81a348d6aed80cada.js", js(20_000) + "(a[2],16),(b[14],16),(c[7],16),(d[9],16)" + js(5_000));

  const names = [], hashes = [];
  const chunk = (n, name, extra = "") => {
    const hash = (0x10000000 + n * 7919).toString(16);
    names.push(`${n}:"${name}"`); hashes.push(`${n}:"${hash}"`);
    add(`${name}.${hash}a.js`, js(8_000 + Math.floor(random() * 40_000)) + extra + js(4_000));
  };
  // One operation each in a bookmark chunk, a list chunk and a shared chunk, so discovery
  // reads the entry bundles and then about 50 lazily loaded chunks.
  chunk(1001, "bundle.Bookmarks", operationJs("Bookmarks"));
  chunk(1002, "bundle.BookmarkFolders", operationJs("BookmarkFolderTimeline"));
  chunk(1003, "shared~bundle.UserLists~loader.Lists", operationJs("ListOwnerships"));
  for (let n = 0; n < 90; n++) chunk(2000 + n, `shared~bundle.Feature${String(n).padStart(3, "0")}`, n === 45 ? operationJs("GenericTimelineById") : "");
  for (let n = 0; n < 500; n++) chunk(5000 + n, `bundle.Screen${n}~bundle.Panel${n % 90}~loader.SideNav${n % 7}`);
  names.push('59924:"ondemand.s"'); hashes.push('59924:"81a348d6aed80cad"');

  const row = () => `${Array.from({ length: 11 }, () => 20 + Math.floor(random() * 230)).join(" ")}`;
  const frame = (n) => `<svg id="loading-x-anim-${n}" viewBox="0 0 54 54"><g><path d="M 0 0 L 1 1"></path><path d="M 10,30 C${Array.from({ length: 16 }, row).join(" C ")}"></path></g></svg>`;
  const key = Buffer.from(Array.from({ length: 48 }, (_, n) => (n * 37 + 11) % 256)).toString("base64");
  const state = JSON.stringify({ featureSwitch: Object.fromEntries(Array.from({ length: 1500 }, (_, n) => [`rweb_switch_${n}_enabled`, { value: n % 2 === 0 }])), session: { user_id: "1000" }, entities: { users: user(0) } });
  const page = `<!DOCTYPE html><html dir="ltr" lang="en"><head><meta charset="utf-8" /><meta name="twitter-site-verification" content="${key}"/>` +
    `<link rel="preload" as="script" href="https://abs.twimg.com/responsive-web/client-web/vendor.aaaaaaaa.js" /><style>${"body{margin:0}.r-abc{display:flex}".repeat(300)}</style></head><body>` +
    `<noscript><p>JavaScript is not available.</p></noscript><div id="react-root"><div id="placeholder">${[0, 1, 2, 3].map(frame).join("")}</div></div>` +
    `<script>window.__INITIAL_STATE__=${state};</script>` +
    `<script>t.u=e=>(({${names.join(",")}})[e]||e)+"."+({${hashes.join(",")}})[e]+"a.js",t.miniCssF=e=>e+".css"</script>` +
    ["vendor.aaaaaaaa", "en.bbbbbbbb", "main.cccccccc"].map((name) => `<script src="https://abs.twimg.com/responsive-web/client-web/${name}.js"></script>`).join("") + "</body></html>";
  return { files, page };
}

const PAGE = 20;
const { files, page } = assets();
const FOCAL = "1900000000000000001";
const timeline = (path) => (start) => path.reduceRight((value, key) => ({ [key]: value }), instructions(start, PAGE));
const GRAPHQL = {
  HomeTimeline: timeline(["home", "home_timeline_urt", "instructions"]),
  HomeLatestTimeline: timeline(["home", "home_timeline_urt", "instructions"]),
  SearchTimeline: timeline(["search_by_raw_query", "search_timeline", "timeline", "instructions"]),
  UserTweets: timeline(["user", "result", "timeline", "timeline", "instructions"]),
  Bookmarks: timeline(["bookmark_timeline_v2", "timeline", "instructions"]),
  Likes: timeline(["user", "result", "timeline", "timeline", "instructions"]),
  TweetDetail: (start) => ({ threaded_conversation_with_injections_v2: { instructions: instructions(start, 30, FOCAL) } }),
  UserByScreenName: () => ({ user: { result: user(0) } }),
};

const encoded = new Map();
/** Bodies are brotli-compressed once and served from memory, so the server adds little noise. */
const body = (key, type, make) => {
  if (!encoded.has(key)) {
    seed = [...key].reduce((sum, ch) => (sum * 31 + ch.charCodeAt(0)) % 2147483647, 7);
    const plain = Buffer.from(make());
    encoded.set(key, { type, plain: plain.length, bytes: brotliCompressSync(plain, { params: { [constants.BROTLI_PARAM_QUALITY]: 5 } }) });
  }
  return encoded.get(key);
};

function answer(host, target) {
  const url = new URL(target, `https://${host}`);
  if (host === "abs.twimg.com") {
    const file = files.get(url.pathname);
    return file ? body(url.pathname, "application/javascript; charset=utf-8", () => file) : null;
  }
  const operation = /\/graphql\/[^/]+\/(\w+)/.exec(url.pathname)?.[1];
  if (operation && GRAPHQL[operation]) {
    const cursor = JSON.parse(url.searchParams.get("variables") ?? "{}").cursor ?? "page-0";
    const start = Number(cursor.replace("page-", "")) * PAGE;
    return body(`${operation}:${start}`, "application/json; charset=utf-8", () => JSON.stringify({ data: GRAPHQL[operation](start) }));
  }
  if (operation) return null;
  if (/\/account\/(verify_credentials|settings)\.json$/.test(url.pathname)) {
    return body("account", "application/json; charset=utf-8", () => JSON.stringify({ screen_name: "user_0", name: "User 0", user_id: "1000", id_str: "1000", protected: false, language: "en" }));
  }
  return body("page", "text/html; charset=utf-8", () => page);
}

// --- servers ------------------------------------------------------------------------

let log = [];
let failures = [];
const secure = createSecureServer({ ...certificates(), allowHTTP1: true }, (request, response) => {
  const host = (request.headers[":authority"] ?? request.headers.host ?? "").split(":")[0];
  request.resume();
  request.on("end", () => {
    const path = request.url.split("?")[0];
    const failure = failures.find((entry) => path.includes(entry.path))?.status;
    const found = failure ? null : answer(host, request.url);
    const status = failure ?? (found ? 200 : 404);
    log.push({ method: request.method, host, path, status, bytes: found?.bytes.length ?? 0, plain: found?.plain ?? 0 });
    if (!found) { response.writeHead(status); response.end(); return; }
    response.writeHead(200, { "content-type": found.type, "content-encoding": "br", "content-length": found.bytes.length, "cache-control": "no-cache" });
    response.end(found.bytes);
  });
});

/** Wraps a socket so each chunk arrives half a round trip after it was sent. */
function delayed(socket) {
  if (rtt === 0) return socket;
  const later = (action) => setTimeout(action, rtt / 2);
  const stream = new Duplex({
    read() {},
    write(chunk, _encoding, done) { later(() => socket.writable && socket.write(chunk)); done(); },
    final(done) { later(() => socket.end()); done(); },
  });
  socket.on("data", (chunk) => later(() => stream.push(chunk)));
  socket.on("end", () => later(() => stream.push(null)));
  socket.on("error", () => stream.destroy());
  return stream;
}

let connections = 0;
const proxy = createServer((request, response) => {
  const url = new URL(request.url, "http://mock");
  if (url.pathname === "/reset") { log = []; connections = 0; failures = []; }
  if (url.pathname === "/fail") failures.push({ path: url.searchParams.get("path"), status: Number(url.searchParams.get("status")) });
  response.end(JSON.stringify({ connections, requests: log }));
});
proxy.on("connect", (_request, socket) => {
  connections += 1;
  socket.setNoDelay(true);
  socket.on("error", () => {});
  // One round trip for the TCP handshake that a direct connection would need.
  setTimeout(() => {
    socket.write("HTTP/1.1 200 Connection established\r\n\r\n");
    secure.emit("connection", delayed(socket));
  }, rtt);
});
secure.on("sessionError", () => {});
secure.on("tlsClientError", (error) => console.error("tls:", error.message));

// Encode everything up front so the first request is not slower than the rest.
for (const path of files.keys()) answer("abs.twimg.com", path);
answer("x.com", "/home");
answer("x.com", "/i/api/1.1/account/settings.json");
for (const operation of Object.keys(GRAPHQL)) {
  const pages = operation === "Bookmarks" ? 20 : 1;
  for (let n = 0; n < pages; n++) {
    const variables = encodeURIComponent(JSON.stringify(n === 0 ? {} : { cursor: `page-${n}` }));
    answer("x.com", `/i/api/graphql/id/${operation}?variables=${variables}`);
  }
}
proxy.listen(port, "127.0.0.1", () => console.log(`ready ${port}`));
