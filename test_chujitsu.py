"""python test_chujitsu.py で走る。HTML は実サイトの構造をなぞった作り物（人名は架空）。"""
from chujitsu import Dom, parse_events, parse_group, parse_handouts, parse_show, parse_sokai

SVG = '<svg viewBox="0 0 24 24"><path d="M5 12h14"></path></svg>'


def main_of(body):
    return Dom(f"<html><body><main class='x'>{body}</main><aside><a href='/exhibitor'>トップ</a></aside></body></html>").root.one("main")


assert parse_events(main_of(f"""
  <a href="/exhibitor/icho27" class="card"><div><h2>2027いちょう祭</h2></div>{SVG}</a>
  <a href="/exhibitor/saori27"><div><h2>2027サーオリ</h2></div></a>""")) == [
    {"event": "icho27", "name": "2027いちょう祭"}, {"event": "saori27", "name": "2027サーオリ"}]

show = parse_show(main_of(f"""
  <nav><ul><li><a href="/exhibitor">トップ</a></li></ul></nav><h1>2027サーオリ</h1>
  <a href="/exhibitor/saori27/group/1"><div><span>{SVG}<span>テスト同好会</span></span></div></a>
  <a href="/exhibitor/saori27/group/new"><span>別の団体を登録する</span></a>
  <ul data-sokais><li data-sokai="first"><a href="/exhibitor/saori27/sokai/first">第一回総会</a>
    <span class="badge">未出席</span></li></ul>
  <a href="/exhibitor/saori27/handout" data-handout-link><div><span>配布資料</span><span>2件</span></div></a>"""), "saori27")
assert show == {"event": "saori27", "name": "2027サーオリ", "groups": [{"id": 1, "name": "テスト同好会"}],
                "sokais": [{"key": "first", "name": "第一回総会", "status": "未出席"}], "handouts": 2}, show

group = parse_group(main_of("""
  <h1>テスト同好会</h1>
  <div role="alert" data-missing-phone><span>電話番号の登録が必要です。</span><div><a href="/account">プロフィール</a></div></div>
  <section data-group-info><table><tbody><tr><th>団体名</th><td>テスト同好会</td></tr>
    <tr><th>公認／非公認</th><td>非公認</td></tr></tbody></table></section>
  <section id="members" data-members><h2>団体のメンバー <span aria-label="1件">1</span></h2>
    <ul><li>山田 太郎</li><li>鈴木 花子</li></ul>
    <table data-join-requests><tbody><tr><td>佐藤 次郎</td>
      <td><time datetime="2026-12-03T11:33:31+09:00"><span>2026/</span>12/03 11:33</time></td>
      <td><form method="post" action="/exhibitor/icho27/group/2/approval/9/approve"><input type="hidden" name="_token" value="t"><button>承認</button></form></td></tr></tbody></table>
    <input value="https://example.test/join/abc" readonly data-clipboard-target="source">
  </section>
  <section data-projects><a href="/exhibitor/icho27/group/2/project/new"><span>企画を登録する</span></a></section>
  <section data-group-surveys><p>現在提出できるものはありません。</p></section>"""), "icho27", 2)
assert group["info"] == {"団体名": "テスト同好会", "公認／非公認": "非公認"}, group
assert group["members"] == ["山田 太郎", "鈴木 花子"], group
assert group["join_requests"] == [{"name": "佐藤 次郎", "at": "2026-12-03T11:33:31+09:00"}], group
assert group["invite_url"] == "https://example.test/join/abc" and group["projects"] == [] and group["surveys"] == [], group
assert group["notices"] == ["電話番号の登録が必要です。"], group

handouts = parse_handouts(main_of(f"""
  <section class="card" data-handout="2"><div class="card-body"><div><div><div>
    <span>配布日: <time datetime="2026-12-07T00:00:00+09:00"><span>2026/</span>12/07</time></span>
    <a href="/exhibitor/saori27/sokai/first">
      第一回総会
    </a></div><h2>名簿（様式）</h2></div>
    <a href="/exhibitor/saori27/handout/2/file" target="_blank">{SVG}資料を開く</a></div>
    <p>テンプレートです。<br>2行目</p>
    <div class="text-xs">
      名簿（様式）.xlsx
      （9.1 KB）
    </div></div></section>"""), "saori27")
assert handouts == [{"id": 2, "title": "名簿（様式）", "date": "2026-12-07", "sokai": "第一回総会",
                     "file": "名簿（様式）.xlsx", "size": "9.1 KB", "note": "テンプレートです。 2行目",
                     "url": "https://portal.tyuujitu-system.net/exhibitor/saori27/handout/2/file"}], handouts

sokai = parse_sokai(main_of("""
  <h1>第一回総会</h1><div data-attendance-status><span>未出席</span></div>
  <div data-videos><a href="/exhibitor/saori27/sokai/first/watch/1" data-video="1">動画</a></div>
  <div data-guide><p>総会動画です。<br><a href="https://example.test/doc.html">https://example.test/doc.html</a></p></div>"""),
    "saori27", "first")
assert sokai == {"key": "first", "name": "第一回総会", "status": "未出席",
                 "guide": "総会動画です。 https://example.test/doc.html", "links": ["https://example.test/doc.html"],
                 "videos": ["https://portal.tyuujitu-system.net/exhibitor/saori27/sokai/first/watch/1"]}, sokai

from email.message import Message
from chujitsu import filename_of

m = Message()
m["Content-Disposition"] = "attachment; filename=\"__.xlsx\"; filename*=utf-8''%E5%90%8D%E7%B0%BF.xlsx"
assert filename_of(m, "fb") == "名簿.xlsx", filename_of(m, "fb")
m = Message()
m["Content-Disposition"] = 'attachment; filename="../../evil.pdf"'
assert filename_of(m, "fb") == "evil.pdf"
assert filename_of(Message(), "fb") == "fb"

print("ok")
