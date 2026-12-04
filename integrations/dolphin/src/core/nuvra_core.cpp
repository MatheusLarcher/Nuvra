#include "nuvra_core.h"

#include <cerrno>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fcntl.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

namespace nuvra {

// ================================================================== JSON

const Json &Json::operator[](const std::string &key) const {
    static const Json null;
    if (type != Type::Object) return null;
    auto it = obj.find(key);
    return it == obj.end() ? null : it->second;
}

std::string Json::asString(const std::string &def) const {
    return type == Type::String ? str : def;
}

namespace {

struct Parser {
    const std::string &s;
    size_t i = 0;
    int depth = 0;

    void ws() {
        while (i < s.size() && (s[i] == ' ' || s[i] == '\t' || s[i] == '\n' || s[i] == '\r')) ++i;
    }
    bool lit(const char *w) {
        size_t n = std::strlen(w);
        if (s.compare(i, n, w) != 0) return false;
        i += n;
        return true;
    }
    static void utf8(std::string &out, uint32_t cp) {
        if (cp < 0x80) {
            out += char(cp);
        } else if (cp < 0x800) {
            out += char(0xC0 | (cp >> 6));
            out += char(0x80 | (cp & 0x3F));
        } else if (cp < 0x10000) {
            out += char(0xE0 | (cp >> 12));
            out += char(0x80 | ((cp >> 6) & 0x3F));
            out += char(0x80 | (cp & 0x3F));
        } else {
            out += char(0xF0 | (cp >> 18));
            out += char(0x80 | ((cp >> 12) & 0x3F));
            out += char(0x80 | ((cp >> 6) & 0x3F));
            out += char(0x80 | (cp & 0x3F));
        }
    }
    bool hex4(uint32_t &v) {
        if (i + 4 > s.size()) return false;
        v = 0;
        for (int k = 0; k < 4; ++k) {
            char c = s[i++];
            v <<= 4;
            if (c >= '0' && c <= '9') v |= c - '0';
            else if (c >= 'a' && c <= 'f') v |= c - 'a' + 10;
            else if (c >= 'A' && c <= 'F') v |= c - 'A' + 10;
            else return false;
        }
        return true;
    }
    bool string(std::string &out) {
        if (i >= s.size() || s[i] != '"') return false;
        ++i;
        while (i < s.size()) {
            char c = s[i++];
            if (c == '"') return true;
            if (static_cast<unsigned char>(c) < 0x20) return false;
            if (c != '\\') {
                out += c;
                continue;
            }
            if (i >= s.size()) return false;
            char e = s[i++];
            switch (e) {
                case '"': out += '"'; break;
                case '\\': out += '\\'; break;
                case '/': out += '/'; break;
                case 'b': out += '\b'; break;
                case 'f': out += '\f'; break;
                case 'n': out += '\n'; break;
                case 'r': out += '\r'; break;
                case 't': out += '\t'; break;
                case 'u': {
                    uint32_t cp;
                    if (!hex4(cp)) return false;
                    if (cp >= 0xD800 && cp <= 0xDBFF) {
                        uint32_t lo;
                        if (!lit("\\u") || !hex4(lo) || lo < 0xDC00 || lo > 0xDFFF) return false;
                        cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                    }
                    utf8(out, cp);
                    break;
                }
                default: return false;
            }
        }
        return false;
    }
    bool value(Json &v) {
        if (++depth > 64) return false;
        ws();
        if (i >= s.size()) return false;
        bool ok = true;
        char c = s[i];
        if (c == '{') {
            v.type = Json::Type::Object;
            ++i;
            ws();
            if (i < s.size() && s[i] == '}') {
                ++i;
            } else {
                for (;;) {
                    ws();
                    std::string k;
                    if (!string(k)) return false;
                    ws();
                    if (i >= s.size() || s[i++] != ':') return false;
                    Json item;
                    if (!value(item)) return false;
                    v.obj[k] = std::move(item);
                    ws();
                    if (i < s.size() && s[i] == ',') { ++i; continue; }
                    if (i < s.size() && s[i] == '}') { ++i; break; }
                    return false;
                }
            }
        } else if (c == '[') {
            v.type = Json::Type::Array;
            ++i;
            ws();
            if (i < s.size() && s[i] == ']') {
                ++i;
            } else {
                for (;;) {
                    Json item;
                    if (!value(item)) return false;
                    v.arr.push_back(std::move(item));
                    ws();
                    if (i < s.size() && s[i] == ',') { ++i; continue; }
                    if (i < s.size() && s[i] == ']') { ++i; break; }
                    return false;
                }
            }
        } else if (c == '"') {
            v.type = Json::Type::String;
            ok = string(v.str);
        } else if (lit("true")) {
            v.type = Json::Type::Bool;
            v.b = true;
        } else if (lit("false")) {
            v.type = Json::Type::Bool;
        } else if (lit("null")) {
            v.type = Json::Type::Null;
        } else {
            size_t start = i;
            while (i < s.size() && std::strchr("+-0123456789.eE", s[i])) ++i;
            if (start == i) return false;
            v.type = Json::Type::Number;
            v.num = std::strtod(s.substr(start, i - start).c_str(), nullptr);
        }
        --depth;
        return ok;
    }
};

}  // namespace

std::optional<Json> parseJson(const std::string &text) {
    Parser p{text};
    Json v;
    if (!p.value(v)) return std::nullopt;
    p.ws();
    if (p.i != text.size()) return std::nullopt;
    return v;
}

std::string quote(const std::string &s) {
    std::string out = "\"";
    for (unsigned char c : s) {
        switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (c < 0x20) {
                    char buf[8];
                    std::snprintf(buf, sizeof buf, "\\u%04x", c);
                    out += buf;
                } else {
                    out += char(c);
                }
        }
    }
    return out + "\"";
}

// ================================================================== socket

std::string socketPath() {
    if (const char *home = std::getenv("NUVRA_HOME"); home && *home) {
        return std::string(home) + "/run/nuvra.sock";
    }
    if (const char *rt = std::getenv("XDG_RUNTIME_DIR"); rt && rt[0] == '/') {
        return std::string(rt) + "/nuvra/nuvra.sock";
    }
    const char *h = std::getenv("HOME");
    std::string state = std::getenv("XDG_STATE_HOME") && std::getenv("XDG_STATE_HOME")[0] == '/'
                            ? std::getenv("XDG_STATE_HOME")
                            : std::string(h ? h : "") + "/.local/state";
    return state + "/nuvra/nuvra.sock";
}

std::optional<std::string> request(const std::string &socket, const std::string &line,
                                   int timeoutMs) {
    using clock = std::chrono::steady_clock;
    const auto deadline = clock::now() + std::chrono::milliseconds(timeoutMs);
    auto left = [&]() -> int {
        auto ms = std::chrono::duration_cast<std::chrono::milliseconds>(deadline - clock::now())
                      .count();
        return ms > 0 ? int(ms) : 0;
    };

    sockaddr_un addr{};
    addr.sun_family = AF_UNIX;
    if (socket.size() >= sizeof addr.sun_path) return std::nullopt;
    std::memcpy(addr.sun_path, socket.c_str(), socket.size() + 1);

    int fd = ::socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
    if (fd < 0) return std::nullopt;
    struct Closer {
        int fd;
        ~Closer() { ::close(fd); }
    } closer{fd};

    if (::connect(fd, reinterpret_cast<sockaddr *>(&addr), sizeof addr) != 0) {
        if (errno != EINPROGRESS && errno != EAGAIN) return std::nullopt;
        pollfd p{fd, POLLOUT, 0};
        if (::poll(&p, 1, left()) <= 0) return std::nullopt;
        int err = 0;
        socklen_t len = sizeof err;
        if (::getsockopt(fd, SOL_SOCKET, SO_ERROR, &err, &len) != 0 || err != 0) {
            return std::nullopt;
        }
    }

    std::string out = line;
    if (out.empty() || out.back() != '\n') out += '\n';
    size_t sent = 0;
    while (sent < out.size()) {
        ssize_t n = ::send(fd, out.data() + sent, out.size() - sent, MSG_NOSIGNAL);
        if (n > 0) {
            sent += size_t(n);
            continue;
        }
        if (n < 0 && (errno == EAGAIN || errno == EINTR)) {
            pollfd p{fd, POLLOUT, 0};
            if (::poll(&p, 1, left()) <= 0) return std::nullopt;
            continue;
        }
        return std::nullopt;
    }

    std::string in;
    char buf[4096];
    for (;;) {
        auto nl = in.find('\n');
        if (nl != std::string::npos) return in.substr(0, nl);
        if (in.size() > (1u << 20)) return std::nullopt;
        pollfd p{fd, POLLIN, 0};
        int ms = left();
        if (ms <= 0 || ::poll(&p, 1, ms) <= 0) return std::nullopt;
        ssize_t n = ::recv(fd, buf, sizeof buf, 0);
        if (n > 0) {
            in.append(buf, size_t(n));
        } else if (n == 0) {
            return std::nullopt;
        } else if (errno != EAGAIN && errno != EINTR) {
            return std::nullopt;
        }
    }
}

// ================================================================== estado

Badge parseBadge(const std::string &s) {
    if (s == "cloud") return Badge::Cloud;
    if (s == "local") return Badge::Local;
    if (s == "pinned") return Badge::Pinned;
    if (s == "syncing") return Badge::Syncing;
    if (s == "error") return Badge::Error;
    if (s == "excluded") return Badge::Excluded;
    return Badge::Unknown;
}

std::string overlayIcon(Badge b) {
    switch (b) {
        case Badge::Cloud: return "nuvra-cloud";
        case Badge::Local: return "nuvra-local";
        case Badge::Pinned: return "nuvra-pinned";
        case Badge::Syncing: return "nuvra-syncing";
        case Badge::Error: return "nuvra-error";
        case Badge::Excluded: return "nuvra-excluded";
        case Badge::Unknown: break;
    }
    return {};
}

std::string badgeLabel(Badge b) {
    switch (b) {
        case Badge::Cloud: return "Só na nuvem";
        case Badge::Local: return "Na máquina";
        case Badge::Pinned: return "Sempre na máquina";
        case Badge::Syncing: return "Sincronizando";
        case Badge::Error: return "Erro no envio";
        case Badge::Excluded: return "Fora do backup";
        case Badge::Unknown: break;
    }
    return {};
}

std::optional<ItemInfo> parseItemState(const std::string &path, const std::string &response) {
    auto j = parseJson(response);
    if (!j || (*j)["status"].asString() != "ok") return std::nullopt;
    const Json &d = (*j)["data"];
    ItemInfo it;
    it.path = path;
    it.id = d["id"].asString();
    if (it.id.empty()) return std::nullopt;
    it.folder = d["kind"].asString() == "folder";
    it.remote = d["remote"].type == Json::Type::Bool && d["remote"].b;
    it.badge = parseBadge(d["badge"].asString());
    it.pin = d["pin"].asString("none");
    it.folderDecision = d["folder_decision"].asString();
    it.webUrl = d["web_url"].asString();
    return it;
}

bool inScope(const std::string &path, const std::string &mount) {
    if (mount.empty() || path.empty() || path[0] != '/' || mount[0] != '/') return false;
    std::string root = mount;
    while (root.size() > 1 && root.back() == '/') root.pop_back();
    if (path.compare(0, root.size(), root) != 0) return false;
    if (path.size() > root.size() && path[root.size()] != '/') return false;
    // Nada de "." / ".." como componente.
    size_t pos = root.size();
    while (pos < path.size()) {
        size_t next = path.find('/', pos + 1);
        std::string comp = path.substr(pos + 1, next == std::string::npos ? std::string::npos
                                                                          : next - pos - 1);
        if (comp == "." || comp == "..") return false;
        if (next == std::string::npos) break;
        pos = next;
    }
    return true;
}

// ================================================================== menu

std::vector<MenuEntry> buildMenu(const std::vector<ItemInfo> &items) {
    std::vector<MenuEntry> m;
    if (items.empty()) return m;
    const bool single = items.size() == 1;
    bool allKeep = true, allCloudOnly = true, anyCloud = false, anyLocal = false;
    for (const auto &i : items) {
        allKeep &= i.pin == "keep";
        allCloudOnly &= i.pin == "cloud_only";
        if (i.badge == Badge::Excluded || i.badge == Badge::Unknown) continue;
        if (i.folder) {
            // O ícone da pasta resume o conteúdo: fora de "tudo baixado", pode haver dos dois.
            anyCloud |= i.badge != Badge::Local && i.badge != Badge::Pinned;
            anyLocal |= i.badge != Badge::Pinned;
        } else {
            anyCloud |= i.badge == Badge::Cloud;
            anyLocal |= i.badge == Badge::Local;
        }
    }
    if (single) {
        m.push_back({std::nullopt, "Estado: " + badgeLabel(items[0].badge)});
    } else {
        m.push_back({std::nullopt, std::to_string(items.size()) + " itens selecionados"});
    }
    m.push_back({Action::Keep, "Manter na máquina", true, allKeep});
    m.push_back({Action::CloudOnly, "Deixar só na nuvem", true, allCloudOnly});
    if (anyCloud) m.push_back({Action::Download, "Baixar agora"});
    if (anyLocal && !allKeep) m.push_back({Action::Free, "Liberar espaço"});
    if (single && items[0].folder &&
        (items[0].badge == Badge::Excluded || !items[0].folderDecision.empty())) {
        const auto &d = items[0].folderDecision;
        m.push_back({Action::SendAnyway, "Enviar mesmo assim", true, d == "send"});
        m.push_back({Action::KeepOut, "Manter fora do backup", true, d == "keep_out"});
    }
    if (single && items[0].remote && !items[0].webUrl.empty()) {
        m.push_back({Action::OpenWeb, "Ver no Google Drive"});
    }
    return m;
}

std::string actionRequest(Action a, const ItemInfo &item, bool confirm) {
    const std::string p = quote(item.path);
    switch (a) {
        case Action::Keep:
            return R"({"cmd":"pin","path":)" + p + R"(,"pin":")" +
                   (item.pin == "keep" ? "none" : "keep") + "\"}";
        case Action::CloudOnly:
            return R"({"cmd":"pin","path":)" + p + R"(,"pin":")" +
                   (item.pin == "cloud_only" ? "none" : "cloud_only") + "\"}";
        case Action::Download: return R"({"cmd":"download_now","path":)" + p + "}";
        case Action::Free:
            return R"({"cmd":"free_space","path":)" + p + R"(,"confirm":)" +
                   (confirm ? "true" : "false") + "}";
        case Action::SendAnyway:
            return R"({"cmd":"folder_policy","path":)" + p + R"(,"decision":"send"})";
        case Action::KeepOut:
            return R"({"cmd":"folder_policy","path":)" + p + R"(,"decision":"keep_out"})";
        case Action::OpenWeb: break;
    }
    return {};
}

std::string pinRequest(const std::string &path, const std::string &pin) {
    return R"({"cmd":"pin","path":)" + quote(path) + R"(,"pin":)" + quote(pin) + "}";
}

std::string formatBytes(uint64_t bytes) {
    const char *units[] = {"bytes", "KB", "MB", "GB", "TB"};
    double v = double(bytes);
    int u = 0;
    while (v >= 1000 && u < 4) {
        v /= 1000;
        ++u;
    }
    char buf[32];
    if (u == 0) {
        std::snprintf(buf, sizeof buf, "%llu %s", static_cast<unsigned long long>(bytes),
                      bytes == 1 ? "byte" : "bytes");
    } else if (v < 10) {
        std::snprintf(buf, sizeof buf, "%.1f %s", v, units[u]);
    } else {
        std::snprintf(buf, sizeof buf, "%.0f %s", v, units[u]);
    }
    std::string s = buf;
    for (auto &c : s) if (c == '.') c = ',';
    return s;
}

// ================================================================== sessão

Session::Session(std::string socket) : socket_(std::move(socket)) {}

std::optional<Json> Session::send(const std::string &line, int timeoutMs) {
    auto r = request(socket_, line, timeoutMs);
    if (!r) return std::nullopt;
    return parseJson(*r);
}

std::optional<std::string> Session::mount() {
    std::lock_guard<std::mutex> g(mu_);
    auto now = std::chrono::steady_clock::now();
    if (mountTried_ && now - mountAt_ < std::chrono::seconds(5)) return mount_;
    mountTried_ = true;
    mountAt_ = now;
    mount_.reset();
    auto r = request(socket_, R"({"cmd":"status"})", 150);
    if (!r) return std::nullopt;
    auto j = parseJson(*r);
    if (!j || (*j)["status"].asString() != "ok") return std::nullopt;
    const Json &d = (*j)["data"];
    if (d["mounted"].type != Json::Type::Bool || !d["mounted"].b) return std::nullopt;
    std::string m = d["mount_path"].asString();
    if (!m.empty()) mount_ = m;
    return mount_;
}

std::optional<ItemInfo> Session::item(const std::string &path, int timeoutMs) {
    auto m = mount();
    if (!m || !inScope(path, *m)) return std::nullopt;
    auto now = std::chrono::steady_clock::now();
    {
        std::lock_guard<std::mutex> g(mu_);
        auto it = cache_.find(path);
        if (it != cache_.end() && now - it->second.at < std::chrono::seconds(2)) {
            return it->second.info;
        }
    }
    auto r = request(socket_, R"({"cmd":"item_state","path":)" + quote(path) + "}", timeoutMs);
    if (!r) return std::nullopt;
    auto info = parseItemState(path, *r);
    if (info) {
        std::lock_guard<std::mutex> g(mu_);
        if (cache_.size() > 4096) cache_.clear();
        cache_[path] = {*info, now};
    }
    return info;
}

void Session::invalidate() {
    std::lock_guard<std::mutex> g(mu_);
    cache_.clear();
    mountTried_ = false;
}

}  // namespace nuvra
