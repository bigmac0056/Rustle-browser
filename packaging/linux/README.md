# Rustle: пакет для Arch x86_64

Рецепт предназначен для одноразовой Arch x86_64. Он устанавливает только ELF, ярлык, два размера оригинальной иконки и лицензии. `Exec=rustle` не обещает поддержку внешних URL; ассоциаций MIME и назначения по умолчанию нет. См. [проверку на настоящей Omarchy](../../OMARCHY-QUICKSTART.md).

## Восстановить проверенную ветку

В новой папке рядом с распакованным handoff (путь к архиву в переменной `handoff`):

```sh
git clone --no-checkout https://github.com/bigmac0056/Rustle-browser.git rustle-reviewed
cd rustle-reviewed
base=$(cat "$handoff/BASE_SHA.txt"); head=$(cat "$handoff/HEAD_SHA.txt")
git cat-file -e "$base^{commit}"
git bundle verify "$handoff/Rustle-linux.bundle"
ref=$(git bundle list-heads "$handoff/Rustle-linux.bundle" | awk -v h="$head" '$1==h && $2 ~ /^refs\/heads\/codex\/linux-omarchy/ {print $2}')
test -n "$ref" && git fetch "$handoff/Rustle-linux.bundle" "$ref"
test "$(git rev-parse FETCH_HEAD)" = "$head" && git switch --detach "$head"
```

## Собрать полностью локальный пакет

Не выполняй служебные команды на основном ПК без необходимости. В новой VM предварительно установи зависимости и отключи реальное звуковое устройство. Пример для **одноразовой Arch**:

```sh
sudo pacman -Syu --needed base-devel git rustup gtk3 webkit2gtk-4.1 gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav dbus desktop-file-utils
# Только для тестов:
sudo pacman -S --needed python nodejs weston sway wayland libxkbcommon ttf-dejavu grim
pacman -Q gtk3 webkit2gtk-4.1 gstreamer
pkg-config --modversion gtk+-3.0 webkit2gtk-4.1 gstreamer-1.0
```

Дальше **от обычного пользователя**, из чистого checkout указанного SHA:

```sh
export RUSTUP_TOOLCHAIN=1.100.1
rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal --component clippy --component rustfmt --no-self-update
cargo fetch --locked --target x86_64-unknown-linux-gnu
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
node --test tests/*.cjs
root=$PWD
build=$(mktemp -d); export CARGO_BUILD_JOBS=2
packaging/linux/prepare.sh "$build/input"  # исходники из git archive HEAD; не рабочее дерево
cd "$build/input"
export SOURCE_DATE_EPOCH=$(cat SOURCE_DATE_EPOCH)
makepkg --verifysource
makepkg --cleanbuild --check
"$root/packaging/linux/verify-package.sh" ./rustle-0.1.0-4-x86_64.pkg.tar.zst
```

В генерируемом `PKGBUILD` зафиксирован SHA-256 точного локального tar, а не `SKIP`. Сборка вызывает `cargo build --release --locked --offline -p rustle`: нужен прогретый кэш, отсутствующая зависимость останавливает процесс. Даты берутся из коммита. Побитовое равенство разных сборок не предполагается без одинакового toolchain, набора системных пакетов, makepkg.conf и окружения. Если зафиксированный Rust пока недоступен зеркалу, зарегистрируй ошибку и фактическую версию при отдельном повторе; другой Rust не объявляй исходной проверкой.

Проверка до установки сверяет **полное содержимое** pacman-пакета, отсутствие install-скриптов/ссылок, .desktop, архитектуру ELF, GTK3/WebKitGTK API 4.1, динамические пути и зависимости. В одноразовой VM установи именно полученный пакет, проверь установленный экземпляр из пустого рабочего каталога и удаление:

```sh
sudo pacman -U ./rustle-0.1.0-4-x86_64.pkg.tar.zst
pacman -Qo /usr/bin/rustle
qa_parent=$(mktemp -d /tmp/qa-arch-install-XXXXXXXX)
RUSTLE_QA_PACKAGE_PARENT="$qa_parent" "$root/tests/linux/weston-smoke.sh" /usr/bin/rustle
RUSTLE_QA_SCREENSHOT="$qa_parent/fixture.png" python3 "$root/tests/linux/wayland-daily.py" /usr/bin/rustle
(cd "$qa_parent" && sha256sum qa-release-installed/browser.sqlite3 > profile.sha256)
sudo pacman -R rustle
test ! -e /usr/bin/rustle && (cd "$qa_parent" && sha256sum -c profile.sha256)
```

- Weston: новый приватный Wayland-сокет без X11, отдельные HOME/XDG/D-Bus. Release проверяет реальные геометрию Shell/Content и DOM до/после ресайза, SQLite и контрольную загрузку. Не подменяет сетевое скачивание.
- Полный вариант: `weston-smoke.sh /usr/bin/rustle /абсолютный/target/debug/rustle /абсолютный/test-harness`. Сборка и выбор test executable показаны в [arch-ci.sh](arch-ci.sh). GTK-тест проверяет отображение/скрытие Split и изоляцию; debug отдельно проверяет четыре раскладки, навигацию, живые загрузки и сессию в двух процессах с уникальным QA-ключом. Для debug запускай из того же дерева, где собран данный debug-бинарник.
- Sway: настоящий **обычный release**, не smoke-флаг. Закрытый headless compositor, свой виртуальный ввод, временный профиль, синтетическая кириллица и буфер обмена. Не читает и не меняет рабочий стол пользователя. Снимок опционален, только `grim` по прямоугольнику активного собственного PID; существующий файл не заменяется.
## Два независимых результата CI

Ручной [.github/workflows/linux-omarchy.yml](../../.github/workflows/linux-omarchy.yml) после ревью использует одноразовый Arch x86_64-контейнер. Он фиксирует digest образа и версии системных библиотек, не публикует и не прикрепляет пакет. Режимы:

- **`package` (по умолчанию)**: Rust/JS, сборка makepkg без сети, проверка файлов и динамических библиотек, установка, владелец `/usr/bin/rustle` и точный `--version` из пустой папки без дисплея, удаление и контроль SHA-256 заранее созданной метки изолированного профиля. GUI/база браузера здесь **не проверены**.
- **`gui`**: пакетные шаги плюс отдельные Weston и Sway. Если контейнер запрещает необходимые пространства имён для `bwrap`, это **BLOCKED**, а не PASS; если композитор запускается, но тест падает, это **FAIL**. В обоих случаях удаление пакета и контроль метки всё равно выполняются, а задача GUI завершается ненулевым кодом. Если Weston завершился успешно, при удалении дополнительно сверяется SHA-256 созданной браузером SQLite. Sway не подменяется Xvfb. Не запускай Docker с привилегиями, не отключай seccomp/песочницу WebKit, TLS или защитные настройки.

Чтобы повторить, используй отдельный полный клон (**не** bind mount связанного worktree с внешним `.git`) и команду Docker из workflow с чтением `/source` и аргументом `package` или `gui`. Если стандартный Docker блокирует GUI, запусти в **заведомо одноразовой Arch x86_64 VM** с разрешёнными обычными непривилегированными user namespaces, установив проверенный полный клон в доступный на чтение `/source`: `sudo env RUSTLE_DISPOSABLE_ARCH=vm bash /source/packaging/linux/arch-ci.sh gui`. Этот административный сценарий обновляет пакеты и создаёт непривилегированного сборщика: **не запускай его на рабочей Omarchy**. Для сохранения локального проверенного пакета забери файл из VM перед удалением. Публичной публикации нет.

Официальные справки: [Arch WebKitGTK 4.1](https://archlinux.org/packages/extra/x86_64/webkit2gtk-4.1/), [Arch GTK3](https://archlinux.org/packages/extra/x86_64/gtk3/), [Weston](https://man.archlinux.org/man/weston.1.en). Успешная установка библиотек не является доказательством запуска браузера.


### Ветка предварительной сборки

Ручной запуск Arch Linux Preview из Actions или push в `codex/linux-integration` запускает проверку Arch. На выделенном раннере GitHub с KVM сценарий `preview-vm.sh` загружает фиксированный образ Arch по SHA-256. Одноразовая VM получает только Git bundle и собственный временный SSH-ключ для localhost. Сборка, установка, запуск и удаление выполняются внутри VM. Для теста ввода используется [описание протокола виртуальной клавиатуры](https://github.com/atx/wtype/blob/master/protocol/virtual-keyboard-unstable-v1.xml) с лицензией в XML. Тест получает уже открытый сокет изолированного Sway. GTK-тесту нужен собранный рядом с тестовым бинарником debug Rustle.

Если KVM недоступен, контейнер проверяет только пакет. При запросе gui это оставляет красный статус. Артефакт сохраняется после успешной проверки CLI и удаления даже при сбое GUI. Перед публикацией отдельно проверьте отчёт о запуске установленного пакета и явно укажите все оставшиеся сбои.
