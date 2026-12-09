//! 大阪大学大学祭システム（portal.tyuujitu-system.net）の CLI。API は無いので HTML を読み、フォームを送る。
use scraper::{ElementRef, Html, Selector};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

const BASE: &str = "https://portal.tyuujitu-system.net";
const HOST: &str = "portal.tyuujitu-system.net";
const USAGE: &str = "\
大阪大学大学祭システム（portal.tyuujitu-system.net）の CLI

  chujitsu login                  ログインしてセッションを保存（パスワードは保存しない）
  chujitsu events                 イベント一覧
  chujitsu show [EVENT]           所属団体・総会の出席・配布資料の件数（EVENT 省略＝全イベント）
  chujitsu group EVENT [ID]       団体の情報・メンバー・参加リクエスト・企画・提出物（ID 省略＝所属団体すべて）
  chujitsu handouts EVENT         配布資料の一覧
  chujitsu get EVENT ID [-o DIR]  配布資料をダウンロード
  chujitsu sokai EVENT [KEY]      総会の出席状況と案内（KEY 省略＝全部）

  chujitsu forms PATH             そのページにあるフォームと入力欄を表示
  chujitsu submit PATH [--form N] [--dry-run] 名前=値 ...
                                  フォームを送信（指定しない欄はページの初期値のまま。--dry-run＝送らずに中身を表示）
  chujitsu approve EVENT GROUP ID 参加リクエストを承認（ID は group に出る番号）
  chujitsu reject EVENT GROUP ID  参加リクエストを却下

どれも --json で JSON 出力。EVENT は events に出る識別子（例 saori27）。PATH は /exhibitor/... の形。";

fn die(msg: impl AsRef<str>) -> ! {
    eprintln!("{}", msg.as_ref());
    std::process::exit(1)
}

// ---- HTML -------------------------------------------------------------------

fn all<'a>(el: ElementRef<'a>, css: &str) -> Vec<ElementRef<'a>> {
    el.select(&Selector::parse(css).expect("selector")).collect()
}

fn one<'a>(el: ElementRef<'a>, css: &str) -> Option<ElementRef<'a>> {
    all(el, css).into_iter().next()
}

/// 見えている文字だけを空白1つ区切りで（アイコンの svg は飛ばし、br は空白にする）。
fn text(el: ElementRef) -> String {
    fn walk(el: ElementRef, out: &mut String) {
        for c in el.children() {
            if let Some(t) = c.value().as_text() {
                out.push_str(t);
            } else if let Some(e) = ElementRef::wrap(c) {
                match e.value().name() {
                    "svg" | "script" | "style" => {}
                    "br" => out.push(' '),
                    _ => walk(e, out),
                }
            }
        }
    }
    let mut s = String::new();
    walk(el, &mut s);
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn text1(el: ElementRef, css: &str) -> String {
    one(el, css).map(text).unwrap_or_default()
}

fn attr(el: ElementRef, css: &str, name: &str) -> Option<String> {
    one(el, css).and_then(|e| e.value().attr(name)).map(str::to_string)
}

/// key(href) が Some を返す a を (key, 文字) で。同じ key は1回だけ。
fn links(el: ElementRef, key: impl Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for a in all(el, "a[href]") {
        if let Some(k) = key(a.value().attr("href").unwrap_or("")) {
            if !out.iter().any(|(seen, _)| *seen == k) {
                out.push((k, text(a)));
            }
        }
    }
    out
}

/// "12/edit" → Some(12)、"new" → None
fn leading_number(s: &str) -> Option<u64> {
    let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn parse_events(main: ElementRef) -> Value {
    links(main, |h| h.strip_prefix("/exhibitor/").filter(|r| !r.is_empty() && !r.contains('/')).map(str::to_string))
        .into_iter()
        .map(|(event, name)| json!({"event": event, "name": name}))
        .collect()
}

fn parse_show(main: ElementRef, ev: &str) -> Value {
    let prefix = format!("/exhibitor/{ev}/group/");
    let groups: Vec<Value> = links(main, |h| h.strip_prefix(&prefix).filter(|r| r.parse::<u64>().is_ok()).map(str::to_string))
        .into_iter()
        .map(|(id, name)| json!({"id": id.parse::<u64>().unwrap_or(0), "name": name}))
        .collect();
    let sokais: Vec<Value> = all(main, "li[data-sokai]")
        .into_iter()
        .map(|li| json!({"key": li.value().attr("data-sokai"), "name": text1(li, "a"), "status": text1(li, "span")}))
        .collect();
    // 「配布資料 2件」の数字
    let label = text1(main, "a[data-handout-link]");
    let before = label.split('件').next().unwrap_or("");
    let digits: String = before.chars().rev().take_while(char::is_ascii_digit).collect::<Vec<_>>().into_iter().rev().collect();
    let count = if label.contains('件') { digits.parse::<u64>().unwrap_or(0) } else { 0 };
    json!({"event": ev, "name": text1(main, "h1"), "groups": groups, "sokais": sokais, "handouts": count})
}

fn parse_group(main: ElementRef, ev: &str, gid: u64) -> Value {
    let info: Map<String, Value> = all(main, "section[data-group-info] tr")
        .into_iter()
        .map(|tr| (text1(tr, "th"), json!(text1(tr, "td"))))
        .collect();
    let members: Vec<String> = one(main, "section[data-members] ul").map(|ul| all(ul, "li").into_iter().map(text).collect()).unwrap_or_default();
    let requests: Vec<Value> = all(main, "table[data-join-requests] tr")
        .into_iter()
        .filter_map(|tr| {
            // 承認フォームの action（…/approval/9/approve）からリクエストの番号を取る
            let id = all(tr, "form[action]")
                .into_iter()
                .find_map(|f| f.value().attr("action")?.split_once("/approval/")?.1.split('/').next()?.parse::<u64>().ok());
            attr(tr, "time[datetime]", "datetime").map(|at| json!({"id": id, "name": text1(tr, "td"), "at": at}))
        })
        .collect();
    let prefix = format!("/exhibitor/{ev}/group/{gid}/project/");
    let projects: Vec<Value> = links(main, |h| h.strip_prefix(&prefix).and_then(leading_number).map(|n| n.to_string()))
        .into_iter()
        .map(|(id, name)| json!({"id": id.parse::<u64>().unwrap_or(0), "name": name}))
        .collect();
    // 提出物・企画は実データがまだ無く形が分からないので、リンクの文字だけ拾う。出てきたら作り直す
    let surveys: Vec<String> = one(main, "section[data-group-surveys]")
        .map(|s| links(s, |h| h.starts_with('/').then(|| h.to_string())).into_iter().map(|(_, t)| t).collect())
        .unwrap_or_default();
    let notices: Vec<String> = all(main, "div[role=alert]").into_iter().map(|d| text(one(d, "span").unwrap_or(d))).collect();
    json!({
        "id": gid, "name": text1(main, "h1"), "info": info, "members": members, "join_requests": requests,
        "invite_url": attr(main, "input[data-clipboard-target=source]", "value"),
        "projects": projects, "surveys": surveys, "notices": notices,
    })
}

fn parse_handouts(main: ElementRef, ev: &str) -> Value {
    all(main, "section[data-handout]")
        .into_iter()
        .map(|s| {
            let id = s.value().attr("data-handout").unwrap_or("");
            // 最後の div が「ファイル名 （サイズ）」
            let last = all(s, "div").last().map(|d| text(*d)).unwrap_or_default();
            let (file, size) = match (last.strip_suffix('）'), last.rfind('（')) {
                (Some(body), Some(i)) => (body[..i].trim_end().to_string(), Some(body[i + '（'.len_utf8()..].to_string())),
                _ => (last.clone(), None),
            };
            let sokai = all(s, "a[href]")
                .into_iter()
                .find(|a| a.value().attr("href").and_then(|h| h.rsplit_once("/sokai/")).is_some_and(|(_, k)| !k.is_empty() && !k.contains('/')))
                .map(text);
            json!({
                "id": id.parse::<u64>().unwrap_or(0),
                "title": text1(s, "h2"),
                "date": attr(s, "time[datetime]", "datetime").map(|d| d.chars().take(10).collect::<String>()),
                "sokai": sokai, "file": file, "size": size, "note": text1(s, "p"),
                "url": format!("{BASE}/exhibitor/{ev}/handout/{id}/file"),
            })
        })
        .collect()
}

fn parse_sokai(main: ElementRef, key: &str) -> Value {
    let guide = one(main, "div[data-guide]");
    let links: Vec<&str> = guide.map(|g| all(g, "a[href]").into_iter().filter_map(|a| a.value().attr("href")).collect()).unwrap_or_default();
    let videos: Vec<String> = all(main, "a[data-video]").into_iter().filter_map(|a| a.value().attr("href")).map(|h| format!("{BASE}{h}")).collect();
    json!({
        "key": key, "name": text1(main, "h1"),
        "status": one(main, "div[data-attendance-status]").map(text),
        "guide": guide.map(text).unwrap_or_default(), "links": links, "videos": videos,
    })
}

/// Content-Disposition から保存名を取る。日本語名は filename* にしか入っていないので先に見る。
fn filename_of(disposition: &str, fallback: &str) -> String {
    let lower = disposition.to_ascii_lowercase();
    let name = if let Some(i) = lower.find("filename*=utf-8''") {
        let raw = disposition[i + "filename*=utf-8''".len()..].split([';', ' ']).next().unwrap_or("");
        percent_decode(raw)
    } else if let Some(i) = lower.find("filename=") {
        disposition[i + "filename=".len()..].split(';').next().unwrap_or("").trim().trim_matches('"').to_string()
    } else {
        String::new()
    };
    // サーバーが付けた名前をそのまま信用しない（パス区切りより前を落とす）
    let name = name.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if name.is_empty() || name == "." || name == ".." { fallback.to_string() } else { name.to_string() }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(v) => { out.push(v); i += 3 }
            None => { out.push(b[i]); i += 1 }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---- フォーム -----------------------------------------------------------------

/// フォームの入力欄1つ。on＝何も指定しなくてもブラウザが送る欄（チェックの無いチェックボックスやボタンは送られない）。
struct Control {
    name: String,
    kind: String,
    value: String,
    on: bool,
    required: bool,
    /// Symfony の二重送信 CSRF 欄（value が Cookie 名で、送信時に乱数へ差し替える）
    csrf: bool,
    options: Vec<String>,
}

fn controls(form: ElementRef) -> Vec<Control> {
    fn option_value(o: &ElementRef) -> String {
        o.value().attr("value").map(str::to_string).unwrap_or_else(|| text(*o))
    }
    let mut out = Vec::new();
    for el in all(form, "input[name], select[name], textarea[name], button[name]") {
        let v = el.value();
        if v.attr("disabled").is_some() {
            continue;
        }
        let name = v.attr("name").unwrap_or("").to_string();
        let kind = match v.name() {
            "input" => v.attr("type").unwrap_or("text").to_ascii_lowercase(),
            "button" => "submit".to_string(),
            tag => tag.to_string(),
        };
        let attr_value = v.attr("value").unwrap_or("").to_string();
        let (value, on, options) = match kind.as_str() {
            "select" => {
                let opts = all(el, "option");
                let selected = opts.iter().find(|o| o.value().attr("selected").is_some());
                // shortcut: 複数選択の select は選択済みの先頭1つだけ送る。必要になったら全部送るようにする
                let chosen = if v.attr("multiple").is_some() { selected } else { selected.or(opts.first()) };
                (chosen.map(option_value).unwrap_or_default(), chosen.is_some(), opts.iter().map(|o| format!("{}＝{}", option_value(o), text(*o))).collect())
            }
            "textarea" => (el.text().collect(), true, vec![]),
            "checkbox" | "radio" => (v.attr("value").unwrap_or("on").to_string(), v.attr("checked").is_some(), vec![]),
            "submit" | "button" | "image" | "reset" => (attr_value, false, vec![]),
            _ => (attr_value, true, vec![]),
        };
        let marked = name == "_csrf_token" || v.attr("data-controller").is_some_and(|c| c.split_whitespace().any(|x| x == "csrf-protection"));
        let csrf = marked && (4..=22).contains(&value.len()) && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        out.push(Control { name, kind, value, on, required: v.attr("required").is_some(), csrf, options });
    }
    out
}

fn is_post(form: &ElementRef) -> bool {
    form.value().attr("method").is_some_and(|m| m.eq_ignore_ascii_case("post"))
}

/// 送信先のパス。action が無ければ今のページ。よそのホストへは送らない。
fn action_of(form: ElementRef, page: &str) -> String {
    let a = form.value().attr("action").unwrap_or("").trim();
    let a = a.strip_prefix(BASE).unwrap_or(a);
    if a.is_empty() {
        page.to_string()
    } else if a.starts_with('/') && !a.starts_with("//") {
        a.to_string()
    } else {
        die(format!("想定していない送信先です: {a}"))
    }
}

/// ブラウザの JS と同じ二重送信用の乱数（フォームの値＝Cookie 名の一部・24文字以上）
fn csrf_token() -> String {
    let mut rnd = [0u8; 16];
    getrandom::getrandom(&mut rnd).unwrap_or_else(|e| die(format!("乱数を作れません: {e}")));
    rnd.iter().map(|b| format!("{b:02x}")).collect()
}

// ---- HTTP -------------------------------------------------------------------

type Response = ureq::http::Response<ureq::Body>;

struct Client {
    agent: ureq::Agent,
    jar: BTreeMap<String, String>,
}

fn cookie_file() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).unwrap_or_else(|| die("ホームディレクトリが分かりません"));
    Path::new(&home).join(".config").join("chujitsu").join("cookies.txt")
}

impl Client {
    fn new() -> Self {
        let agent = ureq::Agent::config_builder()
            .max_redirects(0) // 転送は自前で追う（Cookie を拾い、よそのホストへ送らないため）
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .user_agent("Mozilla/5.0 (chujitsu-cli)")
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .build()
            .into();
        Client { agent, jar: BTreeMap::new() }
    }

    /// cookies.txt（Netscape 形式・curl -b でも読める）
    fn load(&mut self) {
        let text = std::fs::read_to_string(cookie_file()).unwrap_or_else(|_| die("先に chujitsu login を実行してください"));
        for line in text.lines() {
            let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
            let f: Vec<&str> = line.split('\t').collect();
            if !line.starts_with('#') && f.len() == 7 {
                self.jar.insert(f[5].to_string(), f[6].to_string());
            }
        }
    }

    fn save(&self) {
        let path = cookie_file();
        let body: String = self.jar.iter().map(|(k, v)| format!("{HOST}\tFALSE\t/\tTRUE\t0\t{k}\t{v}\n")).collect();
        std::fs::create_dir_all(path.parent().unwrap())
            .and_then(|_| std::fs::write(&path, format!("# Netscape HTTP Cookie File\n{body}")))
            .unwrap_or_else(|e| die(format!("セッションを保存できません: {e}")));
    }

    /// GET（form があれば最初の1回だけ POST）して、同じホスト内の転送を追う。戻り値は (最後のパス, 応答)。
    fn request(&mut self, path: &str, mut form: Option<&[(&str, &str)]>) -> (String, Response) {
        let mut path = path.to_string();
        for _ in 0..10 {
            let url = format!("{BASE}{path}");
            let cookie = self.jar.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ");
            let res = match form.take() {
                // Symfony の CSRF 検査は Origin も見る
                Some(f) => self.agent.post(&url).header("Cookie", &cookie).header("Origin", BASE).header("Referer", &url).send_form(f.iter().copied()),
                None if cookie.is_empty() => self.agent.get(&url).call(),
                None => self.agent.get(&url).header("Cookie", &cookie).call(),
            }
            .unwrap_or_else(|e| die(format!("接続できません: {e}")));
            for c in res.headers().get_all("set-cookie") {
                let c = String::from_utf8_lossy(c.as_bytes()).into_owned();
                let (pair, attrs) = c.split_once(';').unwrap_or((&c, ""));
                if let Some((k, v)) = pair.trim().split_once('=') {
                    // Symfony は Cookie を消すとき値を deleted にして期限を過去にする
                    if v == "deleted" || attrs.to_ascii_lowercase().replace(' ', "").contains("max-age=0") {
                        self.jar.remove(k);
                    } else {
                        self.jar.insert(k.to_string(), v.to_string());
                    }
                }
            }
            let location = res.headers().get("location").and_then(|v| v.to_str().ok());
            match location {
                Some(loc) if res.status().is_redirection() => {
                    path = loc.strip_prefix(BASE).unwrap_or(loc).to_string();
                    if !path.starts_with('/') {
                        die(format!("想定外の転送先です: {loc}"));
                    }
                }
                _ => return (path, res),
            }
        }
        die("転送が多すぎます")
    }

    fn authed(&mut self, path: &str) -> Response {
        let (last, res) = self.request(path, None);
        if last.split('?').next() == Some("/login") {
            die("ログインが切れています。chujitsu login を実行してください");
        }
        match res.status().as_u16() {
            200..=299 => {}
            403 => die(format!("権限がありません: {path}")),
            404 => die(format!("見つかりません: {path}")),
            n => die(format!("HTTP {n}: {path}")),
        }
        self.save(); // 更新されたセッション Cookie に追従
        res
    }

    fn page(&mut self, path: &str) -> Html {
        let html = self.authed(path).into_body().read_to_string().unwrap_or_else(|e| die(format!("読み取れません: {e}")));
        Html::parse_document(&html)
    }
}

fn main_of(doc: &Html) -> ElementRef<'_> {
    one(doc.root_element(), "main").unwrap_or_else(|| die("想定していないページです（サイトの作りが変わった可能性があります）"))
}

// ---- コマンド -----------------------------------------------------------------

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn names(v: &Value) -> Vec<&str> {
    arr(v).iter().map(s).collect()
}

fn cmd_login() -> (Value, String) {
    print!("メールアドレス: ");
    std::io::stdout().flush().ok();
    let mut mail = String::new();
    std::io::stdin().read_line(&mut mail).unwrap_or_else(|e| die(format!("入力を読めません: {e}")));
    let pw = rpassword::prompt_password("パスワード: ").unwrap_or_else(|e| die(format!("入力を読めません: {e}")));
    let tok = csrf_token();
    let mut c = Client::new();
    c.jar.insert(format!("__Host-csrf-token_{tok}"), "csrf-token".to_string());
    let form = [("_username", mail.trim()), ("_password", pw.as_str()), ("_remember_me", "on"), ("_csrf_token", tok.as_str())];
    let (last, res) = c.request("/login", Some(&form));
    c.jar.remove(&format!("__Host-csrf-token_{tok}"));
    if last.split('?').next() == Some("/login") || !res.status().is_success() {
        let html = res.into_body().read_to_string().unwrap_or_default();
        let alert = text1(Html::parse_document(&html).root_element(), "div[role=alert]");
        die(format!("ログインできません: {}", if alert.is_empty() { "理由は不明" } else { &alert }));
    }
    c.save();
    (json!({"ok": true}), format!("ログインしました（{}）", cookie_file().display()))
}

fn event_ids(c: &mut Client) -> Vec<String> {
    arr(&parse_events(main_of(&c.page("/exhibitor")))).iter().map(|e| s(&e["event"]).to_string()).collect()
}

fn show(c: &mut Client, ev: &str) -> Value {
    parse_show(main_of(&c.page(&format!("/exhibitor/{ev}"))), ev)
}

fn cmd_events(c: &mut Client) -> (Value, String) {
    let d = parse_events(main_of(&c.page("/exhibitor")));
    let t = arr(&d).iter().map(|e| format!("{}\t{}", s(&e["event"]), s(&e["name"]))).collect::<Vec<_>>().join("\n");
    (d, t)
}

fn cmd_show(c: &mut Client, ev: Option<&str>) -> (Value, String) {
    let evs = ev.map(|e| vec![e.to_string()]).unwrap_or_else(|| event_ids(c));
    let d: Vec<Value> = evs.iter().map(|ev| show(c, ev)).collect();
    let t = d.iter().map(|v| {
        let mut l = vec![format!("{}（{}）", s(&v["name"]), s(&v["event"]))];
        l.extend(arr(&v["groups"]).iter().map(|g| format!("  団体 {}: {}", g["id"], s(&g["name"]))));
        l.extend(arr(&v["sokais"]).iter().map(|k| format!("  総会 {}: {} … {}", s(&k["key"]), s(&k["name"]), s(&k["status"]))));
        l.push(format!("  配布資料 {}件", v["handouts"]));
        l.join("\n")
    }).collect::<Vec<_>>().join("\n\n");
    (json!(d), t)
}

fn cmd_group(c: &mut Client, ev: &str, id: Option<u64>) -> (Value, String) {
    let ids = id.map(|i| vec![i]).unwrap_or_else(|| arr(&show(c, ev)["groups"]).iter().filter_map(|g| g["id"].as_u64()).collect());
    let d: Vec<Value> = ids.iter().map(|&i| parse_group(main_of(&c.page(&format!("/exhibitor/{ev}/group/{i}"))), ev, i)).collect();
    let t = d.iter().map(|g| {
        let mut l = vec![format!("{}（団体 {}）", s(&g["name"]), g["id"])];
        l.extend(g["info"].as_object().into_iter().flatten().map(|(k, v)| format!("  {k}: {}", s(v))));
        l.push(format!("  メンバー {}人: {}", arr(&g["members"]).len(), names(&g["members"]).join("、")));
        l.extend(arr(&g["join_requests"]).iter().map(|r| {
            let id = r["id"].as_u64().map(|i| format!(" {i}")).unwrap_or_default();
            format!("  参加リクエスト{id}: {}（{}）", s(&r["name"]), s(&r["at"]).chars().take(16).collect::<String>().replace('T', " "))
        }));
        l.extend(g["invite_url"].as_str().map(|u| format!("  招待リンク: {u}")));
        l.extend(arr(&g["projects"]).iter().map(|p| format!("  企画 {}: {}", p["id"], s(&p["name"]))));
        l.extend(names(&g["surveys"]).iter().map(|x| format!("  提出物: {x}")));
        l.extend(names(&g["notices"]).iter().map(|x| format!("  ! {x}")));
        l.join("\n")
    }).collect::<Vec<_>>().join("\n\n");
    (json!(d), t)
}

fn cmd_handouts(c: &mut Client, ev: &str) -> (Value, String) {
    let d = parse_handouts(main_of(&c.page(&format!("/exhibitor/{ev}/handout"))), ev);
    let t = arr(&d).iter().map(|h| {
        let size = h["size"].as_str().map(|x| format!("（{x}）")).unwrap_or_default();
        let note = if s(&h["note"]).is_empty() { String::new() } else { format!("\n\t{}", s(&h["note"])) };
        format!("{}\t{}\t{}\t{}{size}{note}", h["id"], s(&h["date"]), s(&h["title"]), s(&h["file"]))
    }).collect::<Vec<_>>().join("\n");
    (d, if t.is_empty() { "配布資料はありません".to_string() } else { t })
}

fn cmd_get(c: &mut Client, ev: &str, id: u64, out: &str) -> (Value, String) {
    let res = c.authed(&format!("/exhibitor/{ev}/handout/{id}/file"));
    let disposition = res.headers().get("content-disposition").map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).unwrap_or_default();
    let dest = Path::new(out).join(filename_of(&disposition, &format!("handout-{id}")));
    // create_new＝既にあれば失敗（上書きしない）
    let mut file = std::fs::File::create_new(&dest).unwrap_or_else(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => die(format!("既にあります（上書きしません）: {}", dest.display())),
        _ => die(format!("保存できません: {}: {e}", dest.display())),
    });
    // into_reader は大きさの上限なし（read_to_vec は 10MB まで）
    let n = std::io::copy(&mut res.into_body().into_reader(), &mut file).unwrap_or_else(|e| {
        drop(std::fs::remove_file(&dest)); // 途中までのファイルを残さない
        die(format!("ダウンロードに失敗しました: {e}"))
    });
    (json!({"path": dest.display().to_string(), "bytes": n}), format!("{}（{n} バイト）", dest.display()))
}

fn cmd_sokai(c: &mut Client, ev: &str, key: Option<&str>) -> (Value, String) {
    let keys = key.map(|k| vec![k.to_string()]).unwrap_or_else(|| arr(&show(c, ev)["sokais"]).iter().map(|k| s(&k["key"]).to_string()).collect());
    let d: Vec<Value> = keys.iter().map(|k| parse_sokai(main_of(&c.page(&format!("/exhibitor/{ev}/sokai/{k}"))), k)).collect();
    let t = d.iter().map(|v| {
        let mut l = vec![format!("{}（{}） … {}", s(&v["name"]), s(&v["key"]), s(&v["status"])), format!("  {}", s(&v["guide"]))];
        l.extend(arr(&v["videos"]).iter().map(|x| format!("  動画: {}", s(x))));
        l.join("\n")
    }).collect::<Vec<_>>().join("\n\n");
    (json!(d), if t.is_empty() { "総会はありません".to_string() } else { t })
}

fn cmd_forms(c: &mut Client, page: &str) -> (Value, String) {
    let doc = c.page(page);
    let d: Vec<Value> = all(main_of(&doc), "form").into_iter().enumerate().map(|(i, f)| {
        let fields: Vec<Value> = controls(f).iter().map(|x| json!({
            "name": x.name, "type": x.kind, "value": x.value, "sent": x.on, "required": x.required, "options": x.options,
        })).collect();
        json!({"form": i + 1, "method": if is_post(&f) { "post" } else { "get" }, "action": action_of(f, page), "fields": fields})
    }).collect();
    let t = d.iter().map(|f| {
        let mut l = vec![format!("フォーム {}: {} {}", f["form"], s(&f["method"]).to_uppercase(), s(&f["action"]))];
        l.extend(arr(&f["fields"]).iter().map(|x| {
            let value: String = s(&x["value"]).chars().take(40).collect();
            let mut line = format!("  {} [{}] = {value}", s(&x["name"]), s(&x["type"]));
            if x["required"] == json!(true) { line += "（必須）" }
            if x["sent"] == json!(false) { line += "（指定しなければ送らない）" }
            if !arr(&x["options"]).is_empty() { line += &format!("\n      選択肢: {}", names(&x["options"]).join(" / ")) }
            line
        }));
        l.join("\n")
    }).collect::<Vec<_>>().join("\n\n");
    (json!(d), if t.is_empty() { "フォームはありません".to_string() } else { t })
}

enum Pick<'a> {
    /// POST のフォームが1つだけならそれ
    Only,
    /// forms に出る番号
    Index(usize),
    /// 送信先のパスが一致するもの
    Action(&'a str),
}

fn cmd_submit(c: &mut Client, page: &str, pick: Pick, sets: &[(String, String)], dry: bool) -> (Value, String) {
    let doc = c.page(page);
    let forms = all(main_of(&doc), "form");
    let form = match pick {
        Pick::Index(i) => *forms.get(i.wrapping_sub(1)).unwrap_or_else(|| die(format!("フォーム {i} はありません。chujitsu forms {page} で確かめてください"))),
        Pick::Action(a) => *forms.iter().find(|f| action_of(**f, page) == a).unwrap_or_else(|| die(format!("送信先 {a} のフォームが {page} に見つかりません"))),
        Pick::Only => {
            let posts: Vec<&ElementRef> = forms.iter().filter(|f| is_post(f)).collect();
            if posts.len() != 1 {
                die(format!("送信できるフォームが {} 個あります。chujitsu forms {page} で番号を確かめて --form N で選んでください", posts.len()));
            }
            *posts[0]
        }
    };
    if !is_post(&form) {
        die("GET のフォーム（絞り込みなど）は対象外です");
    }
    let action = action_of(form, page);
    let ctrls = controls(form);
    if let Some(x) = ctrls.iter().find(|x| x.kind == "file" || x.kind == "password") {
        die(format!("{} の欄（{}）があるフォームは未対応です。ブラウザで操作してください", x.kind, x.name));
    }
    for (k, _) in sets {
        if !ctrls.iter().any(|x| x.name == *k) {
            let known: Vec<&str> = ctrls.iter().map(|x| x.name.as_str()).collect();
            die(format!("{k} という欄はありません。ある欄: {}", known.join(", ")));
        }
    }
    // 指定の無い欄はページの初期値のまま、指定した欄は置き換える
    let mut pairs: Vec<(String, String)> = ctrls.iter().filter(|x| x.on && !sets.iter().any(|(k, _)| *k == x.name)).map(|x| (x.name.clone(), x.value.clone())).collect();
    for (k, v) in sets {
        // チェックボックスとラジオは「名前=」（値なし）で外す
        let toggle = ctrls.iter().any(|x| x.name == *k && (x.kind == "checkbox" || x.kind == "radio"));
        if !(toggle && v.is_empty()) {
            pairs.push((k.clone(), v.clone()));
        }
    }
    // 二重送信 CSRF：欄の値を乱数にし、同じ乱数を名前に含む Cookie を付ける
    let mut cookies: Vec<(String, String)> = Vec::new();
    for x in ctrls.iter().filter(|x| x.csrf) {
        let tok = csrf_token();
        pairs.iter_mut().filter(|p| p.0 == x.name).for_each(|p| p.1 = tok.clone());
        cookies.push((format!("__Host-{}_{tok}", x.value), x.value.clone()));
    }
    let sent: Map<String, Value> = pairs.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    let listing = pairs.iter().map(|(k, v)| format!("  {k} = {}", v.chars().take(60).collect::<String>())).collect::<Vec<_>>().join("\n");
    if dry {
        return (json!({"dry_run": true, "action": action, "fields": sent}), format!("送信していません（--dry-run）。送信先: {action}\n{listing}"));
    }
    for (k, v) in &cookies {
        c.jar.insert(k.clone(), v.clone());
    }
    let body: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let (last, res) = c.request(&action, Some(&body));
    for (k, _) in &cookies {
        c.jar.remove(k);
    }
    if last.split('?').next() == Some("/login") {
        die("ログインが切れています。chujitsu login を実行してください（送信は届いていません）");
    }
    c.save();
    let status = res.status().as_u16();
    let html = res.into_body().read_to_string().unwrap_or_default();
    let page_after = Html::parse_document(&html);
    // shortcut: 成功・失敗の表示の形を実物で見ていないので、通知らしい要素の文字を全部出す。見えたら絞る
    let mut messages: Vec<String> = Vec::new();
    for t in all(page_after.root_element(), "#flashes > *, [role=alert], .text-error").into_iter().map(text) {
        if !t.is_empty() && !messages.contains(&t) {
            messages.push(t);
        }
    }
    // 成功すると別のページへ転送されるのが普通。同じページが返るのは入力エラーのことが多い
    let redirected = last != action;
    let ok = status < 400 && redirected;
    let head = if status >= 400 {
        format!("送信に失敗しました（HTTP {status}）")
    } else if redirected {
        format!("送信しました（転送先 {last}）")
    } else {
        "送信しましたが、同じページが返りました。入力エラーの可能性があります".to_string()
    };
    let t = std::iter::once(head).chain(messages.iter().map(|m| format!("  {m}"))).collect::<Vec<_>>().join("\n");
    (json!({"ok": ok, "status": status, "action": action, "location": last, "messages": messages, "fields": sent}), t)
}

/// URL に入れる値（EVENT・KEY）
fn ident(v: &str) -> &str {
    if v.is_empty() || !v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        die(format!("識別子は events / show に出るものを指定してください（例 saori27）: {v}"));
    }
    v
}

fn number(v: &str) -> u64 {
    v.parse().unwrap_or_else(|_| die(format!("ID は数字で指定してください: {v}")))
}

/// ページのパス（/exhibitor/...）。URL で渡されたらこのサイトのものだけ受ける。
fn page_path(v: &str) -> &str {
    let p = v.strip_prefix(BASE).unwrap_or(v);
    if !p.starts_with('/') || p.starts_with("//") || p.chars().any(|c| c.is_whitespace() || c.is_control()) {
        die(format!("ページは /exhibitor/... の形で指定してください: {v}"));
    }
    p
}

fn take_flag(args: &mut Vec<String>, name: &str) -> bool {
    let found = args.iter().any(|a| a == name);
    args.retain(|a| a != name);
    found
}

fn take_opt(args: &mut Vec<String>, names: &[&str]) -> Option<String> {
    let i = args.iter().position(|a| names.contains(&a.as_str()))?;
    if i + 1 >= args.len() {
        die(format!("{} には値を指定してください", args[i]));
    }
    let v = args.remove(i + 1);
    args.remove(i);
    Some(v)
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let json_out = take_flag(&mut args, "--json");
    let dry = take_flag(&mut args, "--dry-run");
    let out = take_opt(&mut args, &["-o", "--out"]).unwrap_or_else(|| ".".to_string());
    let form = take_opt(&mut args, &["--form"]).map(|n| number(&n) as usize);
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return;
    }
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut c = Client::new();
    if a[0] != "login" {
        c.load();
    }
    let (data, text) = match a.as_slice() {
        ["login"] => cmd_login(),
        ["events"] => cmd_events(&mut c),
        ["show"] => cmd_show(&mut c, None),
        ["show", ev] => cmd_show(&mut c, Some(ident(ev))),
        ["group", ev] => cmd_group(&mut c, ident(ev), None),
        ["group", ev, id] => cmd_group(&mut c, ident(ev), Some(number(id))),
        ["handouts", ev] => cmd_handouts(&mut c, ident(ev)),
        ["get", ev, id] => cmd_get(&mut c, ident(ev), number(id), &out),
        ["sokai", ev] => cmd_sokai(&mut c, ident(ev), None),
        ["sokai", ev, key] => cmd_sokai(&mut c, ident(ev), Some(ident(key))),
        ["forms", page] => cmd_forms(&mut c, page_path(page)),
        ["submit", page, sets @ ..] => {
            let sets: Vec<(String, String)> = sets
                .iter()
                .map(|kv| kv.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())).unwrap_or_else(|| die(format!("欄は 名前=値 の形で指定してください: {kv}"))))
                .collect();
            cmd_submit(&mut c, page_path(page), form.map(Pick::Index).unwrap_or(Pick::Only), &sets, dry)
        }
        [verb @ ("approve" | "reject"), ev, group, id] => {
            let page = format!("/exhibitor/{}/group/{}", ident(ev), number(group));
            cmd_submit(&mut c, &page, Pick::Action(&format!("{page}/approval/{}/{verb}", number(id))), &[], dry)
        }
        _ => die(format!("使い方が違います。\n\n{USAGE}")),
    };
    if json_out {
        println!("{}", serde_json::to_string_pretty(&data).unwrap());
    } else {
        println!("{text}");
    }
    if data.get("ok") == Some(&json!(false)) {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    //! HTML は実サイトの構造をなぞった作り物（人名は架空）。
    use super::*;

    const SVG: &str = r#"<svg viewBox="0 0 24 24"><path d="M5 12h14"></path></svg>"#;

    fn doc(body: &str) -> Html {
        Html::parse_document(&format!("<html><body><main class='x'>{body}</main><aside><a href='/exhibitor'>トップ</a></aside></body></html>"))
    }

    #[test]
    fn events() {
        let d = doc(&format!(r#"<a href="/exhibitor/icho27" class="card"><div><h2>2027いちょう祭</h2></div>{SVG}</a>
            <a href="/exhibitor/saori27"><div><h2>2027サーオリ</h2></div></a>"#));
        assert_eq!(parse_events(main_of(&d)), json!([{"event": "icho27", "name": "2027いちょう祭"}, {"event": "saori27", "name": "2027サーオリ"}]));
    }

    #[test]
    fn show() {
        let d = doc(&format!(r#"<nav><ul><li><a href="/exhibitor">トップ</a></li></ul></nav><h1>2027サーオリ</h1>
            <a href="/exhibitor/saori27/group/1"><div><span>{SVG}<span>テスト同好会</span></span></div></a>
            <a href="/exhibitor/saori27/group/new"><span>別の団体を登録する</span></a>
            <ul data-sokais><li data-sokai="first"><a href="/exhibitor/saori27/sokai/first">第一回総会</a>
              <span class="badge">未出席</span></li></ul>
            <a href="/exhibitor/saori27/handout" data-handout-link><div><span>配布資料</span><span>2件</span></div></a>"#));
        assert_eq!(parse_show(main_of(&d), "saori27"), json!({
            "event": "saori27", "name": "2027サーオリ", "groups": [{"id": 1, "name": "テスト同好会"}],
            "sokais": [{"key": "first", "name": "第一回総会", "status": "未出席"}], "handouts": 2}));
    }

    #[test]
    fn group() {
        let d = doc(r#"<h1>テスト同好会</h1>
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
            <section data-group-surveys><p>現在提出できるものはありません。</p></section>"#);
        assert_eq!(parse_group(main_of(&d), "icho27", 2), json!({
            "id": 2, "name": "テスト同好会", "info": {"団体名": "テスト同好会", "公認／非公認": "非公認"},
            "members": ["山田 太郎", "鈴木 花子"], "join_requests": [{"id": 9, "name": "佐藤 次郎", "at": "2026-12-03T11:33:31+09:00"}],
            "invite_url": "https://example.test/join/abc", "projects": [], "surveys": [], "notices": ["電話番号の登録が必要です。"]}));
    }

    #[test]
    fn handouts() {
        let d = doc(&format!(r#"<section class="card" data-handout="2"><div class="card-body"><div><div><div>
            <span>配布日: <time datetime="2026-12-07T00:00:00+09:00"><span>2026/</span>12/07</time></span>
            <a href="/exhibitor/saori27/sokai/first">
              第一回総会
            </a></div><h2>名簿（様式）</h2></div>
            <a href="/exhibitor/saori27/handout/2/file" target="_blank">{SVG}資料を開く</a></div>
            <p>テンプレートです。<br>2行目</p>
            <div class="text-xs">
              名簿（様式）.xlsx
              （9.1 KB）
            </div></div></section>"#));
        assert_eq!(parse_handouts(main_of(&d), "saori27"), json!([{
            "id": 2, "title": "名簿（様式）", "date": "2026-12-07", "sokai": "第一回総会",
            "file": "名簿（様式）.xlsx", "size": "9.1 KB", "note": "テンプレートです。 2行目",
            "url": "https://portal.tyuujitu-system.net/exhibitor/saori27/handout/2/file"}]));
    }

    #[test]
    fn sokai() {
        let d = doc(r#"<h1>第一回総会</h1><div data-attendance-status><span>未出席</span></div>
            <div data-videos><a href="/exhibitor/saori27/sokai/first/watch/1" data-video="1">動画</a></div>
            <div data-guide><p>総会動画です。<br><a href="https://example.test/doc.html">https://example.test/doc.html</a></p></div>"#);
        assert_eq!(parse_sokai(main_of(&d), "first"), json!({
            "key": "first", "name": "第一回総会", "status": "未出席",
            "guide": "総会動画です。 https://example.test/doc.html", "links": ["https://example.test/doc.html"],
            "videos": ["https://portal.tyuujitu-system.net/exhibitor/saori27/sokai/first/watch/1"]}));
    }

    #[test]
    fn filename() {
        assert_eq!(filename_of("attachment; filename=\"__.xlsx\"; filename*=utf-8''%E5%90%8D%E7%B0%BF.xlsx", "fb"), "名簿.xlsx");
        assert_eq!(filename_of("attachment; filename=\"../../evil.pdf\"", "fb"), "evil.pdf");
        assert_eq!(filename_of("attachment; filename*=UTF-8''..%2F..%5Cevil.pdf", "fb"), "evil.pdf");
        assert_eq!(filename_of("", "fb"), "fb");
        assert_eq!(filename_of("attachment; filename=\"..\"", "fb"), "fb");
    }
}
