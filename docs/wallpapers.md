# Фотографии новой вкладки

Фотографии поставляются в составе приложения. Открытие вкладки не обращается к фотохостингам.
Исходники уменьшены и сжаты для встроенной HTML-страницы.

- mountains.jpg — [Mount Moran Sunset](https://commons.wikimedia.org/wiki/File:Mount_Moran_Sunset_(52113097034).jpg), A. Falgoust, NPS, public domain (США).
- forest.jpg — [Dense mist over pine trees](https://commons.wikimedia.org/wiki/File:Dense_mist_over_pine_trees_(Unsplash).jpg), Patrick Fore, CC0 1.0.
- sakura.jpg — [Flowers](https://commons.wikimedia.org/wiki/File:Flowers_(20190401-OC-LSC-0512).jpg), Lance Cheung, USDA, public domain (США).
- `porcelain.jpg` — [Foggy mountains](https://commons.wikimedia.org/wiki/File:Foggy_mountains_(Unsplash).jpg), Gabriel Santiago, [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/).
- `tokyo.jpg` — [Skyscrapers of Shinjuku 2009 January (revised)](https://commons.wikimedia.org/wiki/File:Skyscrapers_of_Shinjuku_2009_January_(revised).jpg), Morio, [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/). Уменьшенная и сжатая копия распространяется по той же лицензии.

«Неон» (`night.svg`) и «Импульс» (`edge.svg`) — оригинальные статичные векторные фоны Rustle для Night City и Edgerunner. Они встраиваются по одному только при выборе соответствующего фона. Нет удалённых ресурсов и фоновой анимации.

«Закат» и «Схема» хранятся в виде статичных рисунков `eva.svg` и `circuit.svg`. Для фотографий в файлах `*-small.jpg` хранятся уменьшенные версии для предпросмотра. Миниатюры загружаются в оболочку. В HTML новой вкладки попадает только выбранный фон. Проверка `new_tab_fits_webview` ограничивает длину HTML с учётом кодирования UTF-16 в WebView2.

В правой панели «Настроить» → «Фон» можно выбрать JPEG, PNG или WebP до 20 МиБ, до 8192 пикселей по стороне и до 128 МиБ декодированных пикселей. Rust учитывает ориентацию и сохраняет в профиле `wallpaper.jpg` для EVA и стандартных тем либо `wallpaper-sakuga.jpg` для Porcelain (совместимость со старыми профилями), `wallpaper-tokyo.jpg` для Tokyo Day, `wallpaper-night.jpg` для Night City и `wallpaper-edge.jpg` для Edgerunner. Копия ограничена 1920 × 1200 и 600 КиБ, исходные метаданные удаляются. Копия остаётся при переключении на встроенные фоны. Выбор другого файла заменяет копию только в текущей группе тем. Смена обоев перезагружает пустые стартовые страницы и сбрасывает незавершённый ввод в их центральных полях.
