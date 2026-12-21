<p align="center">
  <img src="docs/readme/rustle.svg" width="100%" alt="Браузер Rustle">
</p>

<h3 align="center">У каждого проекта свои вкладки. Даже если вернёшься к нему через месяц.</h3>

<p align="center">
  <a href="README.md">English</a> · <strong>Русский</strong>
  &nbsp; &nbsp; <a href="#скачать">Скачать</a> · <a href="#первые-пять-минут">Знакомство</a> · <a href="GUIDE.ru.md">Руководство</a> · <a href="https://github.com/bigmac0056/Rustle-browser/releases">Релизы</a>
</p>

<p align="center">
  <img src="docs/readme/porcelain.png" width="49%" alt="Rustle на macOS в светлой теме с вкладками сверху">
  <img src="docs/readme/night.png" width="49%" alt="Rustle на macOS в тёмной неоновой теме с вкладками слева">
</p>

**Rustle** — браузер с открытым исходным кодом на Rust. Раздели работу, учёбу и личные дела по пространствам с общими входами на сайты. Когда захочешь отложить проект, сохрани его вкладки одним набором.

## Скачать

| Платформа | Последняя сборка | Движок |
| --- | --- | --- |
| macOS · Apple Silicon | [DMG в релизах](https://github.com/bigmac0056/Rustle-browser/releases/latest) · [ZIP](https://github.com/bigmac0056/Rustle-browser/releases/latest/download/Rustle-macos-arm64.zip) | WKWebView |
| Windows · x64 | [Переносимый EXE](https://github.com/bigmac0056/Rustle-browser/releases/latest/download/Rustle-windows-x64.exe) | [WebView2 Evergreen](https://developer.microsoft.com/microsoft-edge/webview2/) |
| Arch Linux / Omarchy · x86_64 | [Пакет Arch](https://github.com/bigmac0056/Rustle-browser/releases/latest/download/rustle-arch-x86_64.pkg.tar.zst) · [Установка](OMARCHY-QUICKSTART.md) | WebKitGTK 4.1 |

> [!NOTE]
> Это предварительная версия с русским интерфейсом. Набор функций и совместимость с сайтами зависят от платформы. Сборка для macOS не прошла нотаризацию Apple, у EXE для Windows нет подписи Authenticode. [Как проверить скачанный файл](docs/release.md)

## Первые пять минут

1. **Разложи вкладки по пространствам.** Создай «Учёбу» для расписания и конспектов. Вернись в «Личное» — входы на сайты сохранятся. Панель вкладок можно поставить у любого края окна.
2. **Найди вкладку по трём буквам.** Открой YouTube, переключись на соседнюю вкладку и нажми <kbd>⌘</kbd> + <kbd>K</kbd> или <kbd>Ctrl</kbd> + <kbd>K</kbd>. Набери `ytb` и выбери YouTube.
3. **Отложи проект до выходных.** В палитре команд выбери **Библиотека сессий и инструменты**. Дай набору имя, выбери цвет и добавь теги. При восстановлении сохранённые ссылки откроются рядом с текущими вкладками. Приватные вкладки и введённый в формы текст в набор не попадут.

## Что ещё умеет Rustle

| Задача | Как это работает |
| --- | --- |
| **Свериться с документацией** | Открой справочник и рабочую страницу рядом в одном окне. Для длинных статей включи режим чтения. |
| **Снять страницу целиком** | На Mac выбери **Вся страница**, чтобы сохранить PNG до 24 Мп без панелей браузера. Для снимка того, что сейчас на экране, выбери **Видимая часть**. |
| **Убрать лишнее с сайтов** | Включи фильтры рекламы и трекеров или добавь исключение для сайта. На Mac в журнале видно, какие ресурсы совпали с правилами фильтрации. |
| **Настроить под себя** | Выбери тему, поменяй порядок кнопок и экспортируй настройки. Данные сайтов, сессии и ключи API останутся в профиле. |

### По желанию

- **ИИ в боковой панели** · Подключи локальную модель через Ollama или выбери облачного провайдера. Перед отправкой можно просмотреть данные страницы. На Mac предложенное действие на сайте требует отдельного подтверждения. [Настройка](GUIDE.ru.md#ии-сайдбар)
- **Bitwarden OSS** · Входит в сборку для Mac и требует macOS 15.4 или новее. Выбери **Расширения → Включить Bitwarden** и настрой доступ к сайтам. При необходимости запусти синхронизацию вручную. [Подробности](GUIDE.ru.md#bitwarden-для-macos)

## Сборка из исходников

В CI используется Rust 1.100.1. На Mac понадобятся Xcode Command Line Tools, на Windows — MSVC x64 и Windows SDK, на Arch — GTK 3 и WebKitGTK 4.1.

```sh
git clone https://github.com/bigmac0056/Rustle-browser.git
cd Rustle-browser
cargo run --locked -p rustle
```

[Руководство](GUIDE.ru.md) · [Спецификация](SPEC.md) · [IPC](docs/ipc.md) · [Замеры памяти](bench/macos/README.md) · [Сообщить об ошибке](https://github.com/bigmac0056/Rustle-browser/issues)

[Лицензия MIT](LICENSE) · [Сторонние компоненты](THIRD_PARTY_NOTICES.md) · [Авторы обоев](docs/wallpapers.md)
