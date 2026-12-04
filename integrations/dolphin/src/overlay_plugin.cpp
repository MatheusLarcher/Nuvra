// Ícone de estado sobre arquivos e pastas da pasta do Nuvra (KF6 KOverlayIconPlugin).
// Só pergunta ao serviço, com prazo curto; serviço parado = nenhum ícone, sem travar.

#include "core/nuvra_core.h"

#include <KOverlayIconPlugin>
#include <KPluginFactory>
#include <QTimer>
#include <QUrl>

#include <deque>
#include <unordered_map>

namespace {
constexpr int kOverlayTimeoutMs = 150;
constexpr int kRefreshMs = 3000;
constexpr size_t kTracked = 512;
}  // namespace

class NuvraOverlayPlugin : public KOverlayIconPlugin {
    Q_OBJECT
public:
    explicit NuvraOverlayPlugin(QObject *parent, const QVariantList & = {})
        : KOverlayIconPlugin(parent) {
        m_timer.setInterval(kRefreshMs);
        connect(&m_timer, &QTimer::timeout, this, &NuvraOverlayPlugin::refresh);
        m_timer.start();
    }

    QStringList getOverlays(const QUrl &url) override {
        if (!url.isLocalFile()) return {};
        const std::string path = url.toLocalFile().toStdString();
        auto info = m_session.item(path, kOverlayTimeoutMs);
        if (!info) return {};
        const std::string icon = nuvra::overlayIcon(info->badge);
        track(url, icon);
        if (icon.empty()) return {};
        return {QString::fromStdString(icon)};
    }

private:
    void track(const QUrl &url, const std::string &icon) {
        const QString key = url.toLocalFile();
        if (!m_shown.count(key)) {
            m_order.push_back(key);
            if (m_order.size() > kTracked) {
                m_shown.erase(m_order.front());
                m_order.pop_front();
            }
        }
        m_shown[key] = icon;
    }

    // Algo mudou no serviço (evento novo)? Reconsulta os itens já mostrados e avisa o Dolphin.
    void refresh() {
        if (m_shown.empty() || !m_session.mount()) return;
        auto j = m_session.send(R"({"cmd":"events","since":)" + std::to_string(m_lastSeq) +
                                    R"(,"limit":1000})",
                                kOverlayTimeoutMs);
        if (!j || (*j)["status"].asString() != "ok") return;
        const auto &evs = (*j)["data"].arr;
        if (evs.empty()) return;
        const bool first = m_lastSeq == 0;
        for (const auto &e : evs) {
            m_lastSeq = std::max<long long>(m_lastSeq, (long long)e["seq"].num);
        }
        if (first) return;
        m_session.invalidate();
        for (const QString &key : m_order) {
            auto info = m_session.item(key.toStdString(), kOverlayTimeoutMs);
            const std::string icon = info ? nuvra::overlayIcon(info->badge) : std::string();
            if (icon != m_shown[key]) {
                m_shown[key] = icon;
                QStringList list;
                if (!icon.empty()) list << QString::fromStdString(icon);
                Q_EMIT overlaysChanged(QUrl::fromLocalFile(key), list);
            }
        }
    }

    nuvra::Session m_session;
    QTimer m_timer;
    long long m_lastSeq = 0;
    std::unordered_map<QString, std::string> m_shown;
    std::deque<QString> m_order;
};

K_PLUGIN_CLASS_WITH_JSON(NuvraOverlayPlugin, "nuvraoverlay.json")

#include "overlay_plugin.moc"
