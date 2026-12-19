# Изолированная проверка расширений на Mac

Требуются macOS 15.4+, Xcode Command Line Tools, Python 3.11+, Rust и gh.
Пример собирается отдельно от Rustle. Запускать из корня репозитория.
Не вводить учётные данные. Пример завершится после теста.

```sh
export CARGO_HOME="$PWD/.stage1-local/cargo" TMPDIR="$PWD/.stage1-local/tmp"
export CARGO_TARGET_DIR="$PWD/.stage1-local/ext-target"
mkdir -p "$TMPDIR" .stage1-local/ext-qa
python3 tests/macos-webkit/overlap.py
cargo build --offline --locked -p rustle --example webkit_lab --features webkit-lab
python3 tests/macos-webkit/extensions.py fixture
gh release download browser-v2026.11.2 -R bitwarden/clients -p bit-dist-chrome-2026.11.2.zip -D .stage1-local/ext-qa --skip-existing
python3 tests/macos-webkit/prepare.py
python3 tests/macos-webkit/extensions.py bitwarden
```

Подготовка проверяет SHA-256 [архива](https://github.com/bitwarden/clients/releases/tag/browser-v2026.11.2)
и требует отсутствия каталога compat. Повторять подготовку для каждого запуска не нужно.
Не распространять тестовую копию расширения. В ней три ссылки на отсутствующие
константы ExecutionWorld заменены их строковыми значениями. В конце скрипта
запуска автозаполнения добавлена отметка для localhost. Расширение получает
совместимый с Chrome User-Agent только внутри контекста расширения.

Хост использует отдельное временное хранилище. WebKit классифицирует его
как приватное, поэтому доступ разрешён только внутри этого стенда.
Не переносить этот флаг в обычные окна. Контроллер не связан с профилями
Rustle. Вкладка разрешает переход лишь на адрес теста. Дополнительно
разрешён origin api.bitwarden.com для публичной конфигурации. Расширение
может обращаться в сеть. Нет команд оболочки, доступа к буферу через
разрешения расширения и native messaging.

## Интерпретация результатов

- overlap проверяет ответы на два вызова с conditional mediation и повтор.
  Немедленный отказ не воспроизводит ситуацию с зависшим системным запросом.
- fixture требует успешной передачи сообщения, записи и чтения storage,
  регистрации двух динамических скриптов и разделения их глобальных объектов
  после перезагрузки. Веб-страница не должна иметь window.ipc.
- bitwarden проверяет загрузку фона, отметку выполнения скрипта и появление
  поля или кнопки в popup. Код возврата 0 относится только к запуску этих частей.
  Статус platform_reported_available фиксируется отдельно. Ни один тест не
  подтверждает вход в Google. Не проверены сохранение хранилища, Touch ID,
  поддержка нескольких окон и работа с реальными ключами.

### Наблюдения на macOS 27.2 arm64

В локальном тесте conditional mediation недоступен. Все три запроса завершились
NotAllowedError. Условий для проверки механизма [DuckDuckGo](https://github.com/duckduckgo/apple-browsers/blob/main/macOS/DuckDuckGo/Autofill/WebKitPasskeyRequestCanceller.swift)
не возникло. В тестовом расширении прошёл обмен сообщениями между вкладкой
и фоном, оба мира исполнения изолированы. У Bitwarden 2026.11.2 прошли три
проверки запуска. Осталось предупреждение Notification clicked is not supported.
В обоих прогонах platform_reported_available=false. Опыт [Chord](https://github.com/Drzaln/chord-browser#known-platform-limits)
касается ключей из хранилища Bitwarden. Автоматического переноса из iCloud нет.
