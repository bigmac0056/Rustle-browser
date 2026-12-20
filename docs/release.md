# Релизы Rustle

## Сборка и публикация

[Workflow релиза](../.github/workflows/release.yml) предназначен для нового
тега вида `vMAJOR.MINOR.PATCH`. Версия без `v` должна совпадать с версией
пакета Rustle в Cargo. Тег должен указывать на проверенный коммит. До публикации
оба задания сборки должны успешно закончиться. В Releases попадают:

- `Rustle-<версия>-macos-arm64.dmg`;
- `Rustle-<версия>-windows-x64.msi` и переносимый `.exe`;
- `LICENSE`, `THIRD_PARTY_NOTICES.md` и `SHA256SUMS.txt`.

Для локальной упаковки см. [macOS](../packaging/macos/README.md) и
[Windows](../packaging/windows/README.md). Windows job собирает и упаковывает
артефакты, но не устанавливает и не запускает Rustle. Для запуска необходим
[WebView2 Evergreen Runtime x64](https://developer.microsoft.com/microsoft-edge/webview2/).
Intel Mac, Windows ARM64 и Linux в этот выпуск не входят. Публикация начинается
только после того, как сопровождающий сам отправит согласованный тег; этап 6
не отправляет тег и не публикует релиз.

Пакет не зависит от исходников, рабочего каталога или доступности каталога
установки на запись. Rustle получает пользовательский путь у системы:
`~/Library/Application Support/Rustle/` на [macOS](https://developer.apple.com/documentation/foundation/url/applicationsupportdirectory)
и `%LOCALAPPDATA%\Rustle\` на [Windows](https://learn.microsoft.com/en-us/windows/win32/shell/known-folders).
В нём хранятся SQLite, настройки и кэш адблока. Готовые загрузки на macOS сохраняются в системной папке «Загрузки», в Windows — в `downloads/` каталога данных. Переносимый EXE
означает «без установки Rustle», а не «хранение профиля рядом с EXE».
Старые каталоги разработки не мигрируют автоматически. API-ключи остаются
в системном хранилище и не включаются в пакеты. DevTools есть в debug,
а в пакетной сборке выключены.

## Подпись и нотаризация macOS

Нужны членство в Apple Developer Program, действующий сертификат **Developer ID
Application** и доступ к сервису нотаризации. Сначала подпишите вложенный
исполняемый код, затем весь готовый `.app` с Hardened Runtime и защищённой меткой
времени. Локальный упаковщик сейчас делает лишь ad-hoc подпись для Apple Silicon:
при выпуске с Developer ID эту стадию в подготовленном пакете нужно заменить,
а не запускать её снова поверх официальной подписи. Соберите и при необходимости
подпишите DMG после подписи приложения. Проверьте подпись, отправьте конечный
DMG через `notarytool`, дождитесь статуса `Accepted` и прикрепите билет:

```sh
codesign --verify --deep --strict --verbose=2 "$APP"
xcrun notarytool submit "$DMG" --keychain-profile rustle-notary --wait
xcrun stapler staple "$DMG"
xcrun stapler validate "$DMG"
```

Настройте профиль `rustle-notary` в Keychain через `notarytool store-credentials`
или используйте утверждённую командой схему ключа App Store Connect. Ни
сертификаты, ни секреты не входят в репозиторий. В CI подпись включается отдельно
только после подготовки защищённого хранилища и проверки процесса.
См. инструкции Apple по [Developer ID](https://developer.apple.com/help/account/certificates/create-developer-id-certificates),
[нотарификации и Hardened Runtime](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)
и [notarytool/stapler](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow).

## Подпись Windows

Нужен доверенный сертификат для подписи кода или одобренный сервис подписи.
В Windows SDK используйте [SignTool](https://learn.microsoft.com/en-us/windows/win32/seccrypto/signtool).
Подпишите `rustle.exe` **до** включения в MSI, затем подпишите готовый MSI.
Для обоих используйте Authenticode с SHA‑256 и [RFC 3161 timestamp](https://learn.microsoft.com/en-us/windows/win32/seccrypto/time-stamping-authenticode-signatures)
от вашего поставщика. Пример для сертификата, доступного в системном хранилище:

```powershell
signtool sign /sha1 <THUMBPRINT> /fd SHA256 /tr <TIMESTAMP_URL> /td SHA256 Rustle.exe
signtool verify /pa /v Rustle.exe
signtool sign /sha1 <THUMBPRINT> /fd SHA256 /tr <TIMESTAMP_URL> /td SHA256 Rustle.msi
signtool verify /pa /v Rustle.msi
```

Отпечаток в `/sha1` выбирает сертификат; `/fd SHA256` определяет дайджест файла,
а `/td SHA256` дайджест метки времени. В готовом workflow нет ни сертификата,
ни входа к сервису подписи. Даже подпись не обещает отсутствия предупреждений
[SmartScreen](https://learn.microsoft.com/windows/apps/package-and-deploy/smartscreen-reputation).

## Если тестовый пакет выпущен без доверенной подписи

Предпочтителен официальный подписанный пакет. Не запускайте непроверенный
файл. Для **заранее ожидаемой тестовой сборки** скачайте артефакт из правильного
репозитория и сверяйте SHA‑256 **именно этого файла** с опубликованным ожидаемым
значением из доверенного источника. Сумма не заменяет подпись и не подтверждает
безопасность; при расхождении, неизвестном источнике или неожиданном
предупреждении не открывайте файл.

**macOS:** проверьте DMG командой `shasum -a 256 "Rustle-<версия>-macos-arm64.dmg"`.
Только для проверенной копии, если вы намеренно тестируете ненотаризованный
релиз и политика устройства это допускает, скопируйте `Rustle.app` из этого
DMG в выбранную папку. Можно воспользоваться [Open Anyway](https://support.apple.com/en-us/102445)
в «Конфиденциальность и безопасность», если кнопка появилась. Альтернатива для
**одной конкретной проверенной копии**, например по указанному ниже пути:

```sh
xattr -d com.apple.quarantine "/Applications/Rustle.app"
```

Не используйте эту команду для других файлов, общих папок или неизвестного
источника. Не выключайте Gatekeeper; если система или администратор блокируют
запуск, дождитесь подписанной и нотаризованной сборки.

**Windows:** сравните `Get-FileHash -Algorithm SHA256 "<точный файл MSI или EXE>"`
с ожидаемым значением. Для проверенной тестовой копии **More info → Run anyway**
допустимо только если этот пункт доступен и политика его разрешает. Если его
нет или файл блокирует Smart App Control/политика организации, не меняйте
системные настройки; дождитесь подписанного файла. См.
[параметры SmartScreen](https://learn.microsoft.com/en-us/windows/security/operating-system-security/virus-and-threat-protection/microsoft-defender-smartscreen/available-settings).

## Проверка пакетной сборки без установки

В уже смонтированном образе запустите бинарник из другого текущего каталога
(не обязательно корня репозитория). Для диагностического режима укажите
новый или пустой абсолютный каталог с именем `qa-release-…` внутри рабочей
папки проверки:

```sh
"$APP/Contents/MacOS/Rustle" --version
"$APP/Contents/MacOS/Rustle" --release-smoke "$QA_ROOT/qa-release-local"
```

Тест открывает настоящие WebView и проверяет размеры до и после ресайза.
SQLite и пробный файл пишутся только в указанный каталог, без сетевого
скачивания, фонового обновления подписок, ключей или обычного профиля.
На Windows см. [чек-лист ручной приёмки](../packaging/windows/README.md).

## Лицензия проекта

[MIT](../LICENSE) выбрана за короткие и понятные разрешения на использование,
изменение и распространение кода Rustle. Она не меняет лицензии зависимостей.
Состав и доступные тексты уведомлений зафиксированы в
[THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) по заблокированным графам
Cargo для обеих целевых платформ, включая некоторые пакеты только для сборки.
После изменений `Cargo.lock` обновите перечень и отдельно проверьте условия
распространения. EasyList и EasyPrivacy загружаются отдельно и не включаются
в пакеты.


Для обновления инвентаря выполните из корня проекта после заполнения локального
кэша Cargo:

```sh
cargo metadata --locked --offline --format-version 1 --filter-platform aarch64-apple-darwin
cargo metadata --locked --offline --format-version 1 --filter-platform x86_64-pc-windows-msvc
```

В каждом выводе пройдите `resolve.nodes[].dependencies` от пакета `rustle`,
объедините оба множества по ID пакета и оставьте внешние компоненты с `source`.
Сохраните версию, объявленную лицензию и доступные `LICENSE`, `COPYING`,
`COPYRIGHT`, `NOTICE` и явно заданный `license_file` из каталога пакета.
Совпадающие тексты можно объединять по SHA‑256. Для разделения runtime и
сборки используйте в `resolve.nodes[].deps[].dep_kinds` обычные рёбра с
`kind: null` и исключите цели только типа `proc-macro`/сборочные цели.
Если исходный архив не содержит текста, проверьте его у правообладателя:
ссылку на исходник нельзя выдавать за проверку всех условий распространения.
