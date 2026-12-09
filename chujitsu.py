"""大阪大学大学祭システム（portal.tyuujitu-system.net）の読み取り用 CLI。API は無いので HTML を読む。

  chujitsu login                  ログインしてセッションを保存（パスワードは保存しない）
  chujitsu events                 イベント一覧
  chujitsu show [EVENT]           所属団体・総会の出席・配布資料の件数（EVENT 省略＝全イベント）
  chujitsu group EVENT [ID]       団体の情報・メンバー・参加リクエスト・企画・提出物（ID 省略＝所属団体すべて）
  chujitsu handouts EVENT         配布資料の一覧
  chujitsu get EVENT ID [-o DIR]  配布資料をダウンロード
  chujitsu sokai EVENT [KEY]      総会の出席状況と案内（KEY 省略＝全部）
  どれも --json で JSON 出力。EVENT は events に出る識別子（例 saori27）。
"""
import argparse, getpass, json, re, secrets, sys, urllib.error, urllib.parse, urllib.request
from html.parser import HTMLParser
from http.cookiejar import MozillaCookieJar
from pathlib import Path

BASE = "https://portal.tyuujitu-system.net"
COOKIES = Path.home() / ".config" / "chujitsu" / "cookies.txt"
VOID = {"area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"}
HIDDEN = {"svg", "script", "style"}


class Node:
    def __init__(self, tag, attrs=(), parent=None):
        self.tag, self.attrs, self.parent, self.kids = tag, dict(attrs), parent, []

    def all(self, tag=None, **attrs):
        """子孫を文書順に。attrs は data_handout=None（属性があれば可）か href=re.compile(...)／文字列。"""
        for k in self.kids:
            if isinstance(k, Node):
                if (tag in (None, k.tag)) and all(_match(k.attrs.get(n.replace("_", "-"), NotImplemented), v)
                                                  for n, v in attrs.items()):
                    yield k
                yield from k.all(tag, **attrs)

    def one(self, tag=None, **attrs):
        return next(self.all(tag, **attrs), None)

    @property
    def text(self):
        return re.sub(r"\s+", " ", "".join(
            k if isinstance(k, str) else "" if k.tag in HIDDEN else k.text + " " * (k.tag == "br")
            for k in self.kids)).strip()


def _match(have, want):
    if have is NotImplemented:
        return False
    return want is None or (want.search(have or "") if isinstance(want, re.Pattern) else have == want)


class Dom(HTMLParser):
    def __init__(self, html):
        super().__init__()
        self.root = self.cur = Node("root")
        self.feed(html)
        self.close()

    def handle_starttag(self, tag, attrs):
        n = Node(tag, attrs, self.cur)
        self.cur.kids.append(n)
        if tag not in VOID:
            self.cur = n

    def handle_endtag(self, tag):
        n = self.cur
        while n.parent and n.tag != tag:
            n = n.parent
        if n.parent:  # 対応する開始タグが無い終了タグは無視
            self.cur = n.parent

    def handle_data(self, data):
        self.cur.kids.append(data)


# ---- HTTP -------------------------------------------------------------------

jar = MozillaCookieJar(COOKIES)
opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar))
opener.addheaders = [("User-Agent", "Mozilla/5.0 (chujitsu-cli)")]


def fetch(path, data=None, cookie=None):
    req = urllib.request.Request(BASE + path, data=urllib.parse.urlencode(data).encode() if data else None)
    if data:  # Symfony の CSRF 検査は Origin も見る
        req.add_header("Origin", BASE)
        req.add_header("Referer", BASE + path)
    if cookie:  # リダイレクト先へは持ち越さない（持ち越すと jar の Cookie が送られない）
        req.add_unredirected_header("Cookie", cookie)
    try:
        return opener.open(req, timeout=30)
    except urllib.error.HTTPError as e:
        sys.exit({403: "権限がありません", 404: "見つかりません"}.get(e.code, f"HTTP {e.code}") + f": {path}")
    except urllib.error.URLError as e:
        sys.exit(f"接続できません: {e.reason}")


def authed(path):
    res = fetch(path)
    if urllib.parse.urlsplit(res.url).path == "/login":
        sys.exit("ログインが切れています。chujitsu login を実行してください")
    jar.save(ignore_discard=True)  # 更新されたセッション Cookie に追従
    return res


def page(path):
    return Dom(authed(path).read().decode()).root.one("main")


# ---- 各画面の読み取り ----------------------------------------------------------

def links(node, pattern):
    """href が pattern に合う a を (1番目のグループ, 文字) で。同じものは1回だけ。"""
    seen = {}
    for a in node.all("a", href=re.compile(pattern)):
        seen.setdefault(re.search(pattern, a.attrs["href"]).group(1), a.text)
    return list(seen.items())


def parse_events(main):
    return [{"event": k, "name": v} for k, v in links(main, r"^/exhibitor/([^/]+)$")]


def parse_show(main, ev):
    count = main.one("a", data_handout_link=None)
    m = re.search(r"(\d+)件", count.text if count else "")
    return {
        "event": ev,
        "name": main.one("h1").text,
        "groups": [{"id": int(k), "name": v} for k, v in links(main, rf"^/exhibitor/{ev}/group/(\d+)$")],
        "sokais": [{"key": li.attrs["data-sokai"], "name": li.one("a").text, "status": li.one("span").text}
                   for li in main.all("li", data_sokai=None)],
        "handouts": int(m.group(1)) if m else 0,
    }


def parse_group(main, ev, gid):
    info = main.one("section", data_group_info=None)
    members = main.one("section", data_members=None)
    requests = main.one("table", data_join_requests=None)
    invite = main.one("input", data_clipboard_target="source")
    surveys = main.one("section", data_group_surveys=None)
    base = rf"^/exhibitor/{ev}/group/{gid}"
    return {
        "id": gid,
        "name": main.one("h1").text,
        "info": {tr.one("th").text: tr.one("td").text for tr in info.all("tr")} if info else {},
        "members": [li.text for li in members.one("ul").all("li")] if members and members.one("ul") else [],
        "join_requests": [{"name": tr.one("td").text, "at": tr.one("time").attrs["datetime"]}
                          for tr in requests.all("tr") if tr.one("time")] if requests else [],
        "invite_url": invite.attrs.get("value") if invite else None,
        "projects": [{"id": int(k), "name": v} for k, v in links(main, base + r"/project/(\d+)")],
        # shortcut: 提出物・企画は実データがまだ無く形が分からないので、リンクの文字だけ拾う。出てきたら作り直す
        "surveys": [v for _, v in links(surveys, r"^(/.+)$")] if surveys else [],
        "notices": [(d.one("span") or d).text for d in main.all("div", role="alert")],
    }


def parse_handouts(main, ev):
    out = []
    for s in main.all("section", data_handout=None):
        f = re.match(r"(.*?)\s*(?:（([^（）]*)）)?$", list(s.all("div"))[-1].text)
        p, sokai = s.one("p"), s.one("a", href=re.compile(r"/sokai/[^/]+$"))
        out.append({
            "id": int(s.attrs["data-handout"]),
            "title": s.one("h2").text,
            "date": s.one("time").attrs["datetime"][:10],
            "sokai": sokai.text if sokai else None,
            "file": f.group(1), "size": f.group(2),
            "note": p.text if p else "",
            "url": f"{BASE}/exhibitor/{ev}/handout/{s.attrs['data-handout']}/file",
        })
    return out


def parse_sokai(main, ev, key):
    status, guide = main.one("div", data_attendance_status=None), main.one("div", data_guide=None)
    return {
        "key": key,
        "name": main.one("h1").text,
        "status": status.text if status else None,
        "guide": guide.text if guide else "",
        "links": [a.attrs["href"] for a in guide.all("a", href=None)] if guide else [],
        "videos": [BASE + a.attrs["href"] for a in main.all("a", data_video=None)],
    }


# ---- コマンド -----------------------------------------------------------------

def cmd_login(a):
    mail, pw = input("メールアドレス: "), getpass.getpass("パスワード: ")
    tok = secrets.token_urlsafe(18)  # ブラウザの JS と同じ二重送信（フォーム値＝Cookie 名の一部）
    res = fetch("/login", {"_username": mail, "_password": pw, "_remember_me": "on", "_csrf_token": tok},
                cookie=f"__Host-csrf-token_{tok}=csrf-token")
    if urllib.parse.urlsplit(res.url).path == "/login":
        alert = Dom(res.read().decode()).root.one("div", role="alert")
        sys.exit("ログインできません: " + (alert.text if alert else "理由は不明"))
    COOKIES.parent.mkdir(parents=True, exist_ok=True)
    jar.save(ignore_discard=True)
    return {"ok": True}, f"ログインしました（{COOKIES}）"


def cmd_events(a):
    d = parse_events(page("/exhibitor"))
    return d, "\n".join(f"{e['event']}\t{e['name']}" for e in d)


def cmd_show(a):
    evs = [a.event] if a.event else [e["event"] for e in parse_events(page("/exhibitor"))]
    d = [parse_show(page(f"/exhibitor/{ev}"), ev) for ev in evs]
    return d, "\n\n".join("\n".join(
        [f"{s['name']}（{s['event']}）"]
        + [f"  団体 {g['id']}: {g['name']}" for g in s["groups"]]
        + [f"  総会 {k['key']}: {k['name']} … {k['status']}" for k in s["sokais"]]
        + [f"  配布資料 {s['handouts']}件"]) for s in d)


def cmd_group(a):
    ids = [a.id] if a.id else [g["id"] for g in parse_show(page(f"/exhibitor/{a.event}"), a.event)["groups"]]
    d = [parse_group(page(f"/exhibitor/{a.event}/group/{i}"), a.event, i) for i in ids]
    return d, "\n\n".join("\n".join(
        [f"{g['name']}（団体 {g['id']}）"]
        + [f"  {k}: {v}" for k, v in g["info"].items()]
        + [f"  メンバー {len(g['members'])}人: " + "、".join(g["members"])]
        + [f"  参加リクエスト: {r['name']}（{r['at'][:16].replace('T', ' ')}）" for r in g["join_requests"]]
        + [f"  招待リンク: {g['invite_url']}"] * bool(g["invite_url"])
        + [f"  企画 {p['id']}: {p['name']}" for p in g["projects"]]
        + [f"  提出物: {s}" for s in g["surveys"]]
        + [f"  ! {n}" for n in g["notices"]]) for g in d)


def cmd_handouts(a):
    d = parse_handouts(page(f"/exhibitor/{a.event}/handout"), a.event)
    return d, "\n".join(
        f"{h['id']}\t{h['date']}\t{h['title']}\t{h['file']}（{h['size']}）" + f"\n\t{h['note']}" * bool(h["note"])
        for h in d) or "配布資料はありません"


def filename_of(msg, fallback):
    """Content-Disposition から保存名を取る。get_filename() は日本語を _ に潰した filename= の方を返すので filename* を先に見る。"""
    m = re.search(r"filename\*=utf-8''([^;\s]+)", msg.get("Content-Disposition", ""), re.I)
    name = urllib.parse.unquote(m.group(1)) if m else msg.get_filename() or fallback
    return Path(name).name or fallback  # サーバーが付けた名前をそのまま信用しない（パス区切りを落とす）


def cmd_get(a):
    res = authed(f"/exhibitor/{a.event}/handout/{a.id}/file")
    dest = Path(a.out) / filename_of(res.headers, f"handout-{a.id}")
    if dest.exists():
        sys.exit(f"既にあります（上書きしません）: {dest}")
    dest.write_bytes(res.read())
    return {"path": str(dest), "bytes": dest.stat().st_size}, f"{dest}（{dest.stat().st_size:,} バイト）"


def cmd_sokai(a):
    keys = [a.key] if a.key else [s["key"] for s in parse_show(page(f"/exhibitor/{a.event}"), a.event)["sokais"]]
    d = [parse_sokai(page(f"/exhibitor/{a.event}/sokai/{k}"), a.event, k) for k in keys]
    return d, "\n\n".join("\n".join(
        [f"{s['name']}（{s['key']}） … {s['status']}", f"  {s['guide']}"]
        + [f"  動画: {v}" for v in s["videos"]]) for s in d) or "総会はありません"


def main(argv=None):
    for s in (sys.stdout, sys.stderr):
        s.reconfigure(encoding="utf-8")  # パイプ先でも cp932 にしない
    p = argparse.ArgumentParser(prog="chujitsu", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--json", action="store_true", help="JSON で出力")
    sub = p.add_subparsers(dest="cmd", required=True)
    new = lambda name: sub.add_parser(name, parents=[common])
    new("login")
    new("events")
    new("show").add_argument("event", nargs="?")
    g = new("group"); g.add_argument("event"); g.add_argument("id", nargs="?", type=int)
    new("handouts").add_argument("event")
    g = new("get"); g.add_argument("event"); g.add_argument("id", type=int); g.add_argument("-o", "--out", default=".")
    g = new("sokai"); g.add_argument("event"); g.add_argument("key", nargs="?")
    a = p.parse_args(argv)
    for v in (getattr(a, "event", None), getattr(a, "key", None)):  # URL に入れる値
        if v and not re.fullmatch(r"[\w-]+", v, re.ASCII):
            sys.exit(f"識別子は events / show に出るものを指定してください（例 saori27）: {v}")
    if a.cmd != "login":
        if not COOKIES.exists():
            sys.exit("先に chujitsu login を実行してください")
        jar.load(ignore_discard=True)
    data, text = globals()["cmd_" + a.cmd](a)
    print(json.dumps(data, ensure_ascii=False, indent=2) if a.json else text)


if __name__ == "__main__":
    main()
