// Testes do núcleo do plugin: mapeamento estado→ícone, menu, escopo, JSON e socket com prazo.
#include "core/nuvra_core.h"

#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <functional>
#include <string>
#include <sys/socket.h>
#include <sys/un.h>
#include <thread>
#include <unistd.h>

using namespace nuvra;

static int failures = 0;
#define CHECK(cond)                                                              \
    do {                                                                         \
        if (!(cond)) {                                                           \
            std::fprintf(stderr, "%s:%d: falhou: %s\n", __FILE__, __LINE__, #cond); \
            ++failures;                                                          \
        }                                                                        \
    } while (0)

static bool has(const std::vector<MenuEntry> &m, Action a) {
    for (auto &e : m) if (e.action && *e.action == a) return true;
    return false;
}
static const MenuEntry *find(const std::vector<MenuEntry> &m, Action a) {
    for (auto &e : m) if (e.action && *e.action == a) return &e;
    return nullptr;
}

static ItemInfo info(bool folder, Badge b, std::string pin = "none", std::string decision = "",
                     bool remote = true) {
    ItemInfo i;
    i.path = "/m/a";
    i.id = "x";
    i.folder = folder;
    i.badge = b;
    i.pin = pin;
    i.folderDecision = decision;
    i.remote = remote;
    if (remote) i.webUrl = "https://drive.google.com/open?id=x";
    return i;
}

// Servidor de socket local de mentira: responde com `handler(linha)` ou fica calado.
struct FakeService {
    std::string path;
    int fd = -1;
    std::thread th;
    std::atomic<int> requests{0};
    std::function<std::string(const std::string &)> handler;
    std::atomic<bool> stop{false};

    explicit FakeService(std::function<std::string(const std::string &)> h) : handler(h) {
        char tmpl[] = "/tmp/nuvra-test-XXXXXX";
        path = std::string(mkdtemp(tmpl)) + "/nuvra.sock";
        fd = ::socket(AF_UNIX, SOCK_STREAM, 0);
        sockaddr_un a{};
        a.sun_family = AF_UNIX;
        std::strcpy(a.sun_path, path.c_str());
        ::bind(fd, reinterpret_cast<sockaddr *>(&a), sizeof a);
        ::listen(fd, 16);
        th = std::thread([this] {
            for (;;) {
                int c = ::accept(fd, nullptr, nullptr);
                if (c < 0 || stop) {
                    if (c >= 0) ::close(c);
                    return;
                }
                std::string in;
                char b[512];
                ssize_t n;
                while (in.find('\n') == std::string::npos && (n = ::read(c, b, sizeof b)) > 0)
                    in.append(b, size_t(n));
                ++requests;
                std::string out = handler(in.substr(0, in.find('\n')));
                if (!out.empty()) {
                    out += "\n";
                    (void)!::write(c, out.data(), out.size());
                } else {
                    std::this_thread::sleep_for(std::chrono::milliseconds(800));
                }
                ::close(c);
            }
        });
    }
    ~FakeService() {
        stop = true;
        ::shutdown(fd, SHUT_RDWR);
        // acorda o accept
        int c = ::socket(AF_UNIX, SOCK_STREAM, 0);
        sockaddr_un a{};
        a.sun_family = AF_UNIX;
        std::strcpy(a.sun_path, path.c_str());
        ::connect(c, reinterpret_cast<sockaddr *>(&a), sizeof a);
        ::close(c);
        th.join();
        ::close(fd);
        ::unlink(path.c_str());
    }
};

static long msSince(std::chrono::steady_clock::time_point t) {
    return long(std::chrono::duration_cast<std::chrono::milliseconds>(
                    std::chrono::steady_clock::now() - t)
                    .count());
}

int main() {
    // --- mapeamento estado → ícone (os seis estados e o desconhecido)
    CHECK(overlayIcon(parseBadge("cloud")) == "nuvra-cloud");
    CHECK(overlayIcon(parseBadge("local")) == "nuvra-local");
    CHECK(overlayIcon(parseBadge("pinned")) == "nuvra-pinned");
    CHECK(overlayIcon(parseBadge("syncing")) == "nuvra-syncing");
    CHECK(overlayIcon(parseBadge("error")) == "nuvra-error");
    CHECK(overlayIcon(parseBadge("excluded")) == "nuvra-excluded");
    CHECK(overlayIcon(parseBadge("outro")).empty());
    CHECK(badgeLabel(Badge::Excluded) == "Fora do backup");

    // --- escopo: só dentro da pasta montada
    const std::string m = "/home/u/Nuvra/Google Drive";
    CHECK(inScope(m, m));
    CHECK(inScope(m + "/a/b.txt", m));
    CHECK(inScope(m + "/a", m + "/"));
    CHECK(!inScope("/home/u/Nuvra/Google Drive2/x", m));
    CHECK(!inScope(m + "/../segredo", m));
    CHECK(!inScope(m + "/a/./b", m));
    CHECK(!inScope("/etc/passwd", m));
    CHECK(!inScope("relativo", m));
    CHECK(!inScope(m + "/x", ""));

    // --- JSON
    auto j = parseJson(R"({"status":"ok","data":{"n":3,"s":"a\"bç😀","l":[1,true,null]}})");
    CHECK(j && (*j)["data"]["n"].num == 3);
    CHECK(j && (*j)["data"]["s"].str == "a\"b\xc3\xa7\xf0\x9f\x98\x80");
    CHECK(j && (*j)["data"]["l"].arr.size() == 3);
    CHECK(!parseJson("{\"a\":1"));
    CHECK(!parseJson("{\"a\":1} lixo"));
    CHECK(!parseJson(std::string(200, '[')));
    auto q = parseJson("{\"p\":" + quote("/a \"b\"\n\\c\x01") + "}");
    CHECK(q && (*q)["p"].str == "/a \"b\"\n\\c\x01");

    // --- estado vindo do serviço
    auto st = parseItemState("/m/f", R"({"status":"ok","data":{"id":"abc","kind":"folder","remote":true,"badge":"excluded","pin":"none","folder_decision":"pending","web_url":"https://drive.google.com/open?id=abc"}})");
    CHECK(st && st->folder && st->badge == Badge::Excluded && st->folderDecision == "pending");
    CHECK(!parseItemState("/m/f", R"({"status":"error","code":"outside_root","message":"x"})"));
    CHECK(!parseItemState("/m/f", "não é json"));

    // --- menu
    auto cloudFile = buildMenu({info(false, Badge::Cloud)});
    CHECK(!cloudFile.front().action);  // cabeçalho com o estado
    CHECK(cloudFile.front().label == "Estado: Só na nuvem");
    CHECK(has(cloudFile, Action::Download) && !has(cloudFile, Action::Free));
    CHECK(has(cloudFile, Action::OpenWeb));
    auto localFile = buildMenu({info(false, Badge::Local)});
    CHECK(has(localFile, Action::Free) && !has(localFile, Action::Download));
    auto pinned = buildMenu({info(false, Badge::Pinned, "keep")});
    CHECK(find(pinned, Action::Keep)->checked && !find(pinned, Action::CloudOnly)->checked);
    CHECK(!has(pinned, Action::Free));
    auto cloudOnly = buildMenu({info(false, Badge::Cloud, "cloud_only")});
    CHECK(find(cloudOnly, Action::CloudOnly)->checked);
    auto excludedDir = buildMenu({info(true, Badge::Excluded, "none", "pending")});
    CHECK(has(excludedDir, Action::SendAnyway) && has(excludedDir, Action::KeepOut));
    CHECK(!has(excludedDir, Action::Free) && !has(excludedDir, Action::Download));
    auto keptOut = buildMenu({info(true, Badge::Excluded, "none", "keep_out")});
    CHECK(find(keptOut, Action::KeepOut)->checked && !find(keptOut, Action::SendAnyway)->checked);
    auto normalDir = buildMenu({info(true, Badge::Local)});
    CHECK(!has(normalDir, Action::SendAnyway) && has(normalDir, Action::Free));
    auto mixedDir = buildMenu({info(true, Badge::Cloud)});
    CHECK(has(mixedDir, Action::Free) && has(mixedDir, Action::Download));
    auto notSent = buildMenu({info(false, Badge::Syncing, "none", "", false)});
    CHECK(!has(notSent, Action::OpenWeb));
    auto multi = buildMenu({info(false, Badge::Local, "keep"), info(false, Badge::Cloud, "none")});
    CHECK(multi.front().label == "2 itens selecionados");
    CHECK(!find(multi, Action::Keep)->checked && !has(multi, Action::OpenWeb));
    CHECK(buildMenu({}).empty());

    // --- pedidos das ações (JSON válido, caminho escapado)
    ItemInfo p = info(false, Badge::Local);
    p.path = "/m/a \"b\".txt";
    for (Action a : {Action::Keep, Action::CloudOnly, Action::Download, Action::Free,
                     Action::SendAnyway, Action::KeepOut}) {
        auto r = parseJson(actionRequest(a, p, true));
        CHECK(r && (*r)["path"].str == p.path && !(*r)["cmd"].asString().empty());
    }
    CHECK((*parseJson(actionRequest(Action::Free, p, false)))["confirm"].b == false);
    CHECK((*parseJson(actionRequest(Action::Keep, p)))["pin"].str == "keep");
    p.pin = "keep";
    CHECK((*parseJson(actionRequest(Action::Keep, p)))["pin"].str == "none");
    CHECK((*parseJson(pinRequest("/m/x", "cloud_only")))["pin"].str == "cloud_only");
    CHECK(actionRequest(Action::OpenWeb, p).empty());

    CHECK(formatBytes(0) == "0 bytes");
    CHECK(formatBytes(340'000'000) == "340 MB");
    CHECK(formatBytes(1'234'000'000) == "1,2 GB");

    // --- socket: serviço parado (socket inexistente) falha na hora
    {
        auto t = std::chrono::steady_clock::now();
        CHECK(!request("/tmp/nuvra-nao-existe/nuvra.sock", R"({"cmd":"ping"})", 150));
        CHECK(msSince(t) < 50);
        Session dead("/tmp/nuvra-nao-existe/nuvra.sock");
        CHECK(!dead.mount());
        CHECK(!dead.item(m + "/a", 150));
    }

    // --- socket: serviço calado não trava além do prazo
    {
        FakeService mute([](const std::string &) { return std::string(); });
        auto t = std::chrono::steady_clock::now();
        CHECK(!request(mute.path, R"({"cmd":"ping"})", 150));
        long el = msSince(t);
        CHECK(el >= 140 && el < 400);
        // Sessão: a falha do status é lembrada; nada de tentar a cada ícone.
        Session s(mute.path);
        t = std::chrono::steady_clock::now();
        for (int i = 0; i < 20; ++i) CHECK(!s.item(m + "/f" + std::to_string(i), 150));
        CHECK(msSince(t) < 400);
        CHECK(mute.requests <= 1);
    }

    // --- sessão com serviço respondendo: escopo antes de perguntar, cache curto
    {
        FakeService svc([&](const std::string &line) -> std::string {
            auto r = parseJson(line);
            if (!r) return R"({"status":"error","code":"bad_request","message":"x"})";
            std::string cmd = (*r)["cmd"].asString();
            if (cmd == "status")
                return R"({"status":"ok","data":{"mounted":true,"mount_path":"/home/u/Nuvra/Google Drive"}})";
            if (cmd == "item_state")
                return R"({"status":"ok","data":{"id":"i1","kind":"file","remote":true,"badge":"syncing","pin":"none"}})";
            return R"({"status":"ok","data":{}})";
        });
        Session s(svc.path);
        CHECK(s.mount() && *s.mount() == m);
        int before = svc.requests;
        CHECK(!s.item("/home/u/Documentos/x.txt", 150));  // fora: nem pergunta
        CHECK(svc.requests == before);
        auto it = s.item(m + "/x.txt", 150);
        CHECK(it && it->badge == Badge::Syncing && overlayIcon(it->badge) == "nuvra-syncing");
        int after = svc.requests;
        CHECK(s.item(m + "/x.txt", 150));  // do cache
        CHECK(svc.requests == after);
        s.invalidate();
        CHECK(s.item(m + "/x.txt", 150));
        CHECK(svc.requests > after);
    }

    // --- serviço sem pasta montada: sem ícone nem menu
    {
        FakeService svc([](const std::string &) {
            return std::string(R"({"status":"ok","data":{"mounted":false,"mount_path":"/home/u/Nuvra/Google Drive"}})");
        });
        Session s(svc.path);
        CHECK(!s.mount());
        CHECK(!s.item(m + "/x.txt", 150));
    }

    if (failures) {
        std::fprintf(stderr, "%d verificações falharam\n", failures);
        return 1;
    }
    std::puts("núcleo do plugin: tudo certo");
    return 0;
}
