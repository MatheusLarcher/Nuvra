// Núcleo do plugin do Dolphin, sem Qt: fala com o serviço pelo socket local, com prazo curto,
// e traduz o estado em ícone e menu. O plugin nunca mexe em arquivo: só repassa o pedido.
#pragma once

#include <chrono>
#include <cstdint>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <vector>

namespace nuvra {

// ------------------------------------------------------------------ JSON mínimo

struct Json {
    enum class Type { Null, Bool, Number, String, Array, Object };
    Type type = Type::Null;
    bool b = false;
    double num = 0;
    std::string str;
    std::vector<Json> arr;
    std::map<std::string, Json> obj;

    const Json &operator[](const std::string &key) const;  // ausente = Null
    bool isNull() const { return type == Type::Null; }
    std::string asString(const std::string &def = {}) const;
};

std::optional<Json> parseJson(const std::string &text);
std::string quote(const std::string &s);  // string JSON com escapes

// ------------------------------------------------------------------ socket

// `$NUVRA_HOME/run/nuvra.sock` ou `$XDG_RUNTIME_DIR/nuvra/nuvra.sock`.
std::string socketPath();

// Envia uma linha e lê uma linha de resposta. Tudo (conectar, escrever, ler) dentro de
// `timeoutMs`. Serviço parado, lento ou socket inexistente = nullopt, sem travar.
std::optional<std::string> request(const std::string &socket, const std::string &line,
                                   int timeoutMs);

// ------------------------------------------------------------------ estado

enum class Badge { Cloud, Local, Pinned, Syncing, Error, Excluded, Unknown };
Badge parseBadge(const std::string &s);
// Nome do ícone instalado em hicolor/scalable/emblems.
std::string overlayIcon(Badge b);
// Texto do estado (leitor de tela e cabeçalho do menu).
std::string badgeLabel(Badge b);

struct ItemInfo {
    std::string path;
    std::string id;
    bool folder = false;
    bool remote = false;
    Badge badge = Badge::Unknown;
    std::string pin;              // none | keep | cloud_only (vale para o item)
    std::string folderDecision;   // "" | pending | keep_out | send
    std::string webUrl;
};

std::optional<ItemInfo> parseItemState(const std::string &path, const std::string &response);

// Caminho dentro da pasta montada? (sem "..", com separador depois da raiz)
bool inScope(const std::string &path, const std::string &mount);

// ------------------------------------------------------------------ menu

enum class Action { Keep, CloudOnly, Download, Free, SendAnyway, KeepOut, OpenWeb };

struct MenuEntry {
    std::optional<Action> action;  // vazio = cabeçalho de estado (desabilitado)
    std::string label;
    bool checkable = false;
    bool checked = false;
};

// Itens do submenu "Nuvra" para a seleção (vazia = sem menu).
std::vector<MenuEntry> buildMenu(const std::vector<ItemInfo> &items);

// Pedido ao serviço para a ação num item. `confirm` vale para "liberar espaço".
std::string actionRequest(Action a, const ItemInfo &item, bool confirm = false);

// Grava a escolha (`keep`, `cloud_only` ou `none`) para o caminho.
std::string pinRequest(const std::string &path, const std::string &pin);

// "340 MB", "1,2 GB".
std::string formatBytes(uint64_t bytes);

// ------------------------------------------------------------------ sessão

// Consulta com cache curto: o Dolphin pede ícone item a item, e o serviço parado não pode
// custar mais que uma tentativa a cada poucos segundos.
class Session {
public:
    explicit Session(std::string socket = socketPath());

    // Pasta montada, se o serviço responde (consulta no máximo a cada 5 s).
    std::optional<std::string> mount();
    std::optional<ItemInfo> item(const std::string &path, int timeoutMs);
    std::optional<Json> send(const std::string &line, int timeoutMs);
    void invalidate();

private:
    std::string socket_;
    std::mutex mu_;
    std::optional<std::string> mount_;
    std::chrono::steady_clock::time_point mountAt_{};
    bool mountTried_ = false;
    struct Cached {
        ItemInfo info;
        std::chrono::steady_clock::time_point at;
    };
    std::map<std::string, Cached> cache_;
};

}  // namespace nuvra
