# Сборка и проверка PeerTalk 0.5.0-beta.6

Команды выполняются в каталоге Cargo.toml. Используйте Rust 1.100.1 со стандартными средствами rustfmt и clippy, Python 3.11+ и C/C++ компилятор для целевой платформы. Cargo.lock фиксирует Rust-зависимости. Источники libopus и SpeexDSP находятся в vendor. Сборке нужен доступ к реестрам при первом запуске. Старый файл BUILD.md описывает предыдущие версии.

## Проверка исходников

Выполняйте сборку в отдельном каталоге без данных профиля. Скрипт Windows заменяет одноимённые EXE в родительской папке. Результат CI использует отдельный каталог dist. Не запускайте сценарии проверки с рабочим профилем или реальным буфером обмена.

- Для изменения перевода правьте locales/messages.tsv, затем выполните python -X utf8 qa/localize.py и python -X utf8 qa/localize.py --check. Проверьте изменения в src/catalog.inc, ui/locale.slint и Strings.java.
- cargo audit, cargo deny --locked check licenses bans sources и cargo tree --locked --target all -d проверяют разные свойства графа. Проверенные версии cargo-audit 0.23.0 и cargo-deny 0.22.3.
- python -X utf8 packaging/inventory.py dist формирует CycloneDX 1.6 и тексты уведомлений. Проверяйте также поставляемые отдельно двоичные компоненты.
- Для Windows запускайте qa/profiles.py, qa/locale_ui.py и qa/screenshots.py через Python только с PT_AUDIT_EXE, указывающим на отдельную копию EXE с ui-audit. Снимки заменяют демонстрационные изображения в release-materials. Для обычной поставки пересоберите без ui-audit. Не распространяйте тестовый EXE.
- Протокол и база не нумеруются версией интерфейса. Согласуйте Cargo, Android versionCode/versionName, установщик, имя DEB, подписи и документацию при следующем изменении версии. Запускайте QA на одной ревизии, сравнивайте контрольные суммы. Тег не создаётся автоматически.

## Windows x64

Откройте Developer PowerShell от Visual Studio 2022 с MSVC x64, Windows SDK 10.0.26100 и NSIS 3.11 Unicode. В проекте не должно быть пользовательской базы, ключей или резервных копий. Скрипт build.ps1 записывает EXE и установщик в родительский каталог. Выберите отдельную папку для сборки, чтобы сохранить прежние файлы.

```powershell
rustup toolchain install 1.100.1 --component clippy,rustfmt
$env:RUSTUP_TOOLCHAIN='1.100.1'
$env:RUST_MIN_STACK='16777216'
$env:PT_SOAK_SECONDS='20'
$env:RUSTFLAGS='-C target-feature=+crt-static'
cargo fmt -p peertalk -- --check
cargo clippy --locked --release --target x86_64-pc-windows-msvc --bin peertalk -- -D warnings
cargo test --locked --release --target x86_64-pc-windows-msvc --bin peertalk -- --nocapture
cargo build --locked --release --target x86_64-pc-windows-msvc --example pair
.\target\x86_64-pc-windows-msvc\release\examples\pair.exe "$env:TEMP\pt-$([guid]::NewGuid())" direct
.\build.ps1 -MakeNSIS 'C:\Program Files (x86)\NSIS\makensis.exe'
.\qa\installer.ps1 -Distribution ..
.\qa\idle.ps1 -Exe ..\PeerTalk.exe
```

Пример pair создаёт два процесса и новые тестовые профили. Указывайте новый путь на каждый запуск. Режимы direct, tcp и invite подходят для локальной проверки. Режимы public и relay обращаются к сетевым службам. Для проверки обновления добавьте к installer.ps1 параметр -Previous с каталогом прежнего дистрибутива. Тест устанавливает программу во временную папку без интеграции и запускает её собственный деинсталлятор.

Для замеров интерфейса соберите отдельную копию с --features ui-audit. В этой сборке есть тестовые команды. Не распространяйте её. Команды ниже рассчитаны на отдельную интерактивную Windows-сессию с PowerShell 7. Используйте только временные профили. Старые сценарии gui.py и migration.py могут менять буфер обмена.

```powershell
cargo build --release --locked --bin peertalk --target x86_64-pc-windows-msvc --features ui-audit
$env:PT_AUDIT_EXE=(Resolve-Path target/x86_64-pc-windows-msvc/release/peertalk.exe).Path
python -X utf8 qa/measure.py 2 --lan
python -X utf8 qa/measure.py 8 --lan
python -X utf8 qa/share_stress.py 50
```

Для проверки перехода с 0.4.1 используйте PT_PREVIOUS_AUDIT и PT_AUDIT_EXE с отдельными соответствующими инструментированными EXE. Выполните python -X utf8 qa/profiles.py. Для проверки обновления установщика передайте в qa/installer.ps1 параметр -Previous с каталогом прежней сборки.

## Linux x86_64

Ориентир для сборки — Ubuntu 22.04 с Python 3.11+ либо Debian 12. Команды для Bash приведены также в .github/workflows/ci.yml. При сборке под более новой glibc проверьте фактическую нижнюю границу через readelf -V и при необходимости повысьте зависимость libc6 в packaging/linux.py. Поставленный ELF собран кросс-компилятором для glibc 2.35.

```bash
sudo apt-get install build-essential pkg-config libasound2-dev libfontconfig1-dev libxkbcommon-dev libwayland-dev libx11-dev libxcb1-dev libdbus-1-dev libsecret-tools gnome-keyring curl
cargo build --release --locked --bin peertalk
cargo test --release --locked --bin peertalk
curl -fLsS -H "Accept: application/octet-stream" https://api.github.com/repos/AppImage/type2-runtime/releases/assets/657374641 -o runtime-x86_64
python3 packaging/linux.py target/release/peertalk runtime-x86_64 dist
dpkg-deb --info dist/peertalk_0.5.0.beta.6_amd64.deb
dist/PeerTalk-x86_64.AppImage --appimage-extract
cmp target/release/peertalk squashfs-root/AppRun
```

Для тестов нужен сеанс D-Bus с разблокированным Secret Service. Используйте отдельную тестовую связку ключей. Для независимой проверки установите в виртуальную среду PySquashfsImage==0.9.0 и запустите python3 qa/linux_packages.py target/release/peertalk runtime-x86_64 dist. Упаковщик проверяет SHA-256 загрузчика AppImage. Если upstream заменит временный артефакт, потребуется сверить новую версию по официальным данным и обновить закреплённую ссылку и хеш.

Для запуска DEB откройте терминал в папке пакета и выполните sudo apt install ./peertalk_0.5.0.beta.6_amd64.deb. Для AppImage выполните chmod +x PeerTalk-x86_64.AppImage и ./PeerTalk-x86_64.AppImage. Без FUSE используйте --appimage-extract-and-run. В AppImage включено приложение, системные службы и библиотеки берутся из ОС.

- Обязательны ALSA, fontconfig, libxkbcommon, графическая сессия и secret-tool с работающим Secret Service. Для диалогов установите zenity или kdialog.
- Для трея нужны gdbus и StatusNotifierWatcher, для уведомлений notify-send. При отсутствии трея закрытие завершает приложение.
- Для показа нужны XDG Desktop Portal с подходящим провайдером окружения, PipeWire, /usr/bin/python3, PyGObject, Gst, GstApp и подключаемые модули GStreamer pipewire и base. Для системного микса нужен parec и монитор PulseAudio либо PipeWire-Pulse. Данные находятся в XDG_DATA_HOME/peertalk или ~/.local/share/peertalk.

## Android ARM64

Контракт вызовов и обработку смены сети можно проверить на JDK 17 без телефона. Тест подаёт начальный снимок сети, повторные уведомления, смену адреса и переход между двумя сетями. Уведомления Android и подключение к реальному оператору требуют проверки на устройстве.

```sh
classes=$(mktemp -d)
javac -d "$classes" android/src/org/peertalk/CallRequest.java android/src/org/peertalk/NetworkState.java qa/BridgeTest.java
java -cp "$classes" org.peertalk.BridgeTest
```

Скрипт packaging/android.sh рассчитан на хост Linux x86_64 с JDK 17, Android SDK, утилитой sdkmanager, переменными ANDROID_HOME и JAVA_HOME. Сбросьте нестандартный CARGO_TARGET_DIR, если он задан.

```bash
rustup target add aarch64-linux-android
sdkmanager "platforms;android-35" "build-tools;35.0.1" "ndk;28.2.13676358"
bash packaging/android.sh
```

Используются clang для API 28, AAudio, Java 8 bytecode, compile/target SDK 35, версия пакета 505. packaging/android.py проверяет SHA-256 зависимостей Kotlin и rustls, наличие классов DEX, выравнивание и подпись. По умолчанию создаётся временный тестовый ключ. Сборки с разными ключами нельзя поставить поверх друг друга. Экспортируйте профиль перед удалением. Для повторной локальной сборки укажите PT_ANDROID_TEST_KEY с приватным PKCS12 вне репозитория и PT_TEST_STORE_PASS через защищённое окружение. Не добавляйте эти данные в исходники, конфигурацию CI или архивы.

## Аудиозаписи, аудит и подписи

1. Скачайте [0010](https://www.voiptroubleshooter.com/open_speech/american/OSR_us_000_0010_8k.wav) и [0030](https://www.voiptroubleshooter.com/open_speech/american/OSR_us_000_0030_8k.wav) в отдельную папку с именами osr0010.wav и osr0030.wav. Сами записи в проект не включены.
2. Установите numpy, scipy и pystoi==0.4.1. Задайте переменную PT_RECORDINGS с абсолютным путём к папке. Выполните python qa/speech.py ПАПКА prepare, затем cargo test --release --locked --bin peertalk -- recorded_speech --ignored --nocapture и python qa/speech.py ПАПКА score. На Windows используйте прежний параметр --target перед двойным дефисом.
3. Для аудита выполните cargo install cargo-audit --version 0.23.0 --locked и cargo audit. Предупреждения о сопровождении перечислены в отчёте. Набор уведомлений меняется при обновлениях базы.
4. Проверяйте подписанные файлы в уже доверенной копии PeerTalk через «О программе → Проверить файл обновления». Сохраните файл .sig рядом с оригиналом и оставьте имя без изменений. Для проверки полного каталога задайте PT_SIGNED_TEST_DIR и выполните cargo test --release --locked --bin peertalk -- signed_packages --ignored. В тесте проверяются также изменённое содержимое, отсутствующая и неверная подписи. Файл src/release.pub содержит только открытый ключ.
5. В GitHub Actions настроены четыре задания. Автоматической публикации релиза и доступа к приватному ключу нет. Сборки CI предназначены для тестирования. Одинаковые версии исходников и инструментов позволяют повторить процесс. Побайтовая идентичность EXE и APK из разных окружений не подтверждалась.

## Контакты в beta.2

Изолированные пары запускаются на тестовом компьютере с рабочим сетевым интерфейсом. В каждом вызове нужен новый пустой путь, который программа создаст сама. Папки содержат тестовые профили и адреса. Не включайте их в публикации.

```powershell
cargo test --release --locked --bin peertalk friend_cycles -- --ignored --nocapture
cargo build --release --locked --example pair
foreach ($mode in 'lan','auto','tcp','stale','both','invite','strict','bad-relay','direct','public','relay') {
    $dir = Join-Path $env:TEMP ("peertalk-qa-" + [guid]::NewGuid())
    & ./target/release/examples/pair.exe $dir $mode
}
```

Для проверок интерфейса соберите отдельные Windows EXE с функцией `ui-audit` на beta.1 и beta.2. Задайте пути через `PT_PREVIOUS_AUDIT` и `PT_AUDIT_EXE`. Выполните `python -X utf8 qa/profiles.py`, `python -X utf8 qa/friend_upgrade.py` и `python -X utf8 qa/locale_ui.py`. Не распространяйте EXE с включённым `ui-audit`.

## Проверка beta.4

[Стресс-тесты и отдельный длительный запуск](STRESS_TEST_REPORT.md) · [матрица платформ](PLATFORM_COMPATIBILITY.md) · [ограничения публикации](KNOWN_ISSUES.md). Сборка ui-audit не предназначена для распространения. Для полного архива используется возможность backup уже поставляемого rusqlite.
