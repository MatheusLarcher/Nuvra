// Submenu "Nuvra" no botão direito do Dolphin (KF6 KAbstractFileItemActionPlugin).
// Aparece só dentro da pasta do Nuvra e com o serviço respondendo. O plugin não apaga nem
// baixa nada: repassa o pedido ao serviço, que confere tudo antes de agir.

#include "core/nuvra_core.h"

#include <KAbstractFileItemActionPlugin>
#include <KFileItemListProperties>
#include <KPluginFactory>
#include <QAction>
#include <QDesktopServices>
#include <QIcon>
#include <QMenu>
#include <QMessageBox>
#include <QPushButton>
#include <QUrl>

namespace {
constexpr int kStateTimeoutMs = 300;
constexpr int kActionTimeoutMs = 1500;
const char *kNoAnswer = "O Nuvra não respondeu. Confira se ele está aberto e tente de novo.";
}  // namespace

class NuvraActionsPlugin : public KAbstractFileItemActionPlugin {
    Q_OBJECT
public:
    explicit NuvraActionsPlugin(QObject *parent, const QVariantList & = {})
        : KAbstractFileItemActionPlugin(parent) {}

    QList<QAction *> actions(const KFileItemListProperties &props, QWidget *parent) override {
        std::vector<nuvra::ItemInfo> items;
        for (const QUrl &url : props.urlList()) {
            if (!url.isLocalFile()) return {};
            auto info = m_session.item(url.toLocalFile().toStdString(), kStateTimeoutMs);
            if (!info) return {};  // fora da pasta, serviço parado ou item desconhecido
            items.push_back(*info);
        }
        const auto entries = nuvra::buildMenu(items);
        if (entries.empty()) return {};

        auto *menu = new QMenu(parent);
        for (const auto &e : entries) {
            auto *a = menu->addAction(QString::fromStdString(e.label));
            if (!e.action) {
                a->setEnabled(false);
                continue;
            }
            a->setCheckable(e.checkable);
            a->setChecked(e.checked);
            const nuvra::Action act = *e.action;
            connect(a, &QAction::triggered, this, [this, act, items, parent] {
                run(act, items, parent);
            });
        }
        auto *root = new QAction(QIcon::fromTheme(QStringLiteral("nuvra-cloud")),
                                 QStringLiteral("Nuvra"), parent);
        root->setMenu(menu);
        return {root};
    }

private:
    bool sendOk(const std::string &line) {
        auto j = m_session.send(line, kActionTimeoutMs);
        if (!j) {
            Q_EMIT error(QString::fromUtf8(kNoAnswer));
            return false;
        }
        if ((*j)["status"].asString() != "ok") {
            Q_EMIT error(QString::fromStdString((*j)["message"].asString(
                "O Nuvra recusou o pedido.")));
            return false;
        }
        return true;
    }

    void run(nuvra::Action act, const std::vector<nuvra::ItemInfo> &items, QWidget *parent) {
        if (act == nuvra::Action::OpenWeb) {
            QDesktopServices::openUrl(QUrl(QString::fromStdString(items.front().webUrl)));
            return;
        }
        if (act == nuvra::Action::Free && !confirmFree(items, parent)) return;
        // Escolha marcada em todos os itens = desmarcar; senão, marcar em todos.
        std::string pin;
        if (act == nuvra::Action::Keep || act == nuvra::Action::CloudOnly) {
            const std::string want = act == nuvra::Action::Keep ? "keep" : "cloud_only";
            bool all = true;
            for (const auto &it : items) all &= it.pin == want;
            pin = all ? "none" : want;
        }
        for (const auto &it : items) {
            const std::string line = pin.empty() ? nuvra::actionRequest(act, it, true)
                                                 : nuvra::pinRequest(it.path, pin);
            if (!sendOk(line)) break;
        }
        m_session.invalidate();
    }

    // Mostra quantos arquivos e quanto espaço antes de liberar.
    bool confirmFree(const std::vector<nuvra::ItemInfo> &items, QWidget *parent) {
        uint64_t files = 0, bytes = 0;
        for (const auto &it : items) {
            auto j = m_session.send(nuvra::actionRequest(nuvra::Action::Free, it, false),
                                    kActionTimeoutMs);
            if (!j || (*j)["status"].asString() != "ok") {
                Q_EMIT error(QString::fromUtf8(kNoAnswer));
                return false;
            }
            files += uint64_t((*j)["data"]["files"].num);
            bytes += uint64_t((*j)["data"]["bytes"].num);
        }
        QMessageBox box(parent);
        box.setWindowTitle(QStringLiteral("Liberar espaço"));
        if (files == 0) {
            box.setIcon(QMessageBox::Information);
            box.setText(QStringLiteral("Nada para liberar."));
            box.setInformativeText(QStringLiteral(
                "Estes arquivos já estão só na nuvem, ainda não foram enviados, estão "
                "marcados para manter na máquina ou estão fora do backup."));
            box.addButton(QStringLiteral("Fechar"), QMessageBox::AcceptRole);
            box.exec();
            return false;
        }
        const QString count = files == 1 ? QStringLiteral("1 arquivo")
                                         : QStringLiteral("%1 arquivos").arg(files);
        box.setIcon(QMessageBox::Question);
        box.setText(QStringLiteral("Liberar %1 (%2) desta máquina?")
                        .arg(count, QString::fromStdString(nuvra::formatBytes(bytes))));
        box.setInformativeText(QStringLiteral(
            "Eles continuam no Google Drive e voltam a ser baixados quando você abrir. "
            "Antes de apagar cada cópia, o Nuvra confere se ela está igual no Drive."));
        auto *ok = box.addButton(QStringLiteral("Liberar espaço"), QMessageBox::AcceptRole);
        box.addButton(QStringLiteral("Cancelar"), QMessageBox::RejectRole);
        box.setDefaultButton(ok);
        box.exec();
        return box.clickedButton() == ok;
    }

    nuvra::Session m_session;
};

K_PLUGIN_CLASS_WITH_JSON(NuvraActionsPlugin, "nuvraactions.json")

#include "actions_plugin.moc"
