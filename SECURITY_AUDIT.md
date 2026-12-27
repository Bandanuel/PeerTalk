# Внутренний аудит безопасности · 0.5.0-beta.4

27 декабря 2026 года. Базовая версия 11a8904. Анализ кода, локальные проверки и сверка состава поставки. Независимая экспертиза, аудит всех нативных библиотек и проверка реальных сетей остаются открытыми.

## Границы доверия

- Ключ профиля создаётся из системной случайности. В src/vault.rs разделены секрет идентичности и случайный ключ данных. Windows использует DPAPI, Linux вызывает secret-tool для ключа обёртки, Android использует Keystore через JNI. Копирование одного keys.dpapi между ОС не является переносом. Процессы с доступом к разблокированному профилю, чтению памяти, системным дампам или клавиатуре выходят за пределы этих гарантий. Полного обнуления всех временных строк Slint, Java и сторонних библиотек не доказано.
- Публичный ID задаёт ожидаемый ключ. QUIC проверяет личность в Iroh. Для TCP используется libp2p TLS с ожидаемым PeerId, проверкой входящего ключа и ALPN. При смене пути не отключается проверка личности. Узел пересылки видит сетевые метаданные и может прерывать, задерживать и сопоставлять трафик. Содержимое штатного сеанса защищено транспортным шифрованием между конечными клиентами. Дополнительного независимого шифрования каждого сообщения с ротацией ключей нет. Для групп используются отдельные каналы к участникам. Каждый разрешённый получатель может сохранить или переслать данные.
- Свойства прямой секретности зависят от согласованного обмена ключами. Для полных сеансов с эфемерным обменом есть защита старого транспортного трафика при последующей утечке долговременного ключа. Это нельзя распространять на произвольное возобновление, PSK без DHE, ранние данные или локальную историю. См. [TLS 1.3, приложение E](https://www.rfc-editor.org/rfc/rfc8446.html#appendix-E) и [TLS в QUIC](https://www.rfc-editor.org/rfc/rfc9001.html). Проверка всех согласованных параметров в полевых сетях не проводилась. Нет Double Ratchet, гарантии восстановления после компрометации или отзыва всех старых копий ключа.
- Захват секрета ID позволяет выдавать себя за владельца. Захват ключа базы вместе с данными раскрывает соответствующую историю. Резервную копию и пароль следует хранить раздельно. Перенос того же ID на второй компьютер не создаёт безопасной синхронизации. Одновременные профили могут расходиться по решениям, доставке и опубликованным маршрутам.
- Подпись приглашения связывает маршрут с указанным ключом. Подмена и истечение срока отклоняются. Замена всего приглашения на чужое требует независимой сверки отпечатков. Сведения об адресе из discovery помогают найти транспорт, но сами по себе не дают права на переписку. Часы влияют на срок жизни приглашений. Отложенное или повторное предложение контролируется операциями контакта, версиями и квитанциями. Сохранена совместимость протоколов. Не доказано отсутствие всех способов отката на старое поведение при смешанных версиях.

## Хранилище и перенос

В SQLite сохраняются открытые индексы, время, ссылки на контакты, признаки авторства и доставки. Шифрование payload не скрывает структуру социальной сети. Используются существующие XChaCha20-Poly1305, случайный nonce 24 байта и привязка к контексту записи. Повторное использование nonce не предусмотрено, глобальный реестр nonce не ведётся. Аутентификация содержимого не защищает от восстановления целиком более старой базы или удаления строк.

Для PTBK02 на Windows и Linux используется снимок SQLite в частной временной базе. В снимке остаются те же открытые метаданные. При выключенной истории доступен только PTBK01. Снимок и файлы не составляют одну транзакцию файловой системы. При исчезновении вложения экспорт завершается с ошибкой. Переносить лучше после остановки редактирования и завершения передач.

Архив использует имеющийся Argon2id с солью 16 байт и параметрами 64 МиБ, 3 прохода, 1 линия. Ключи, зашифрованные строки и блоки файлов идут через штатный seal/open с номером кадра и версией формата в AAD. Ограничение кадра 2 МиБ. Перестановка, неверный пароль, усечение, отсутствие аутентифицированного конца и лишний хвост должны приводить к отказу. Видимы версия, соль и длины. Импорт принимает логические записи фиксированной схемы, а не SQL из архива. Имена файлов ограничены внутренними токенами, файлы создаются без замены, блоки проверяются повторно. Новый профиль готовится в скрытой папке, проходит Db::load и выбирается после подтверждения. Отмена или ошибка убирает рабочую папку при штатном завершении. При аварийном завершении возможны незавершённая копия и остатки .restore-*. На Linux при отказе после регистрации обёртки возможна неиспользуемая запись Secret Service. Принимать только свои доверенные архивы. Массовый импорт чужих архивов и восстановление из полностью занятого тома не испытаны.

## Недоверенные данные и отказ в обслуживании

Проверены границы заголовка 65 536 байт, текста 8 192 байта, вложений 32 МиБ, JPEG-кадра 384 КиБ и 1280 × 720. Ограничены имена, пути и размер файла, есть резервирование свободного места. Защиты от вредоносного содержимого уже сохранённого файла вне приложения нет. Проверка имён не заменяет сканирование файлов. Ограниченные окна сообщений теперь замедляют обработку пачки. Много одновременных подключений всё ещё расходуют слоты, системные ресурсы и время проверки. Полного доказательства устойчивости к DoS нет.

В src/room.rs и сетевом обработчике проверяются членство, автор и разрешение передачи. Проверена доставка оставшимся участникам после выхода. Возможна гонка до получения актуального состава другой стороной. Нельзя отозвать уже полученное. Уход больше не считается квитанцией. В src/sync.rs проверены пересечение заявок, отмена, блокировка, повтор после потери ответа, перезапуск, изоляция квитанций.

На локальных данных прошли 30 000 детерминированных мутаций приглашений, JSON и JPEG. Это ограниченный тест, без измерения покрытия. В диагностике используются коды событий, UTC и счётчики. Перед отправкой пользователь дополнительно проверяет отчёт. Публичные результаты не содержат тел сообщений, полных ID, адресов, приглашений или ключей. Автоматическая телеметрия не добавлена.

## Зависимости и поставка

- Снимок RustSec 3efcfee55 от 27.12.2026. В повторном cargo audit --no-fetch --no-yanked нет известных уязвимостей по этой базе. Онлайн-проверка отозванных публикаций завершилась тайм-аутом. Покрытие этого пункта неполное.
- Семь предупреждений о сопровождении по локальному отчёту. bincode 2.0.1 (2025-0141), chrono 0.4.46 (2026-0543), pin-utils 0.1.1 (2026-0441), ttf-parser 0.25.1 (2026-0192), zbus_names 4.3.5 (2026-0371), zvariant 5.15.1 (2026-0370), zvariant_derive 5.15.1 (2026-0372). Номера приведены без префикса RUSTSEC. Проверять переходы через полное дерево Cargo, отдельно тестировать время, шрифты, DBus и совместимость данных.
- cargo deny --offline --locked check licenses bans sources прошёл. Есть 56 предупреждений о дублирующихся версиях. У vendored libp2p-tls остаются 11 предупреждений об устаревшем API. Аудит версий не заменяет ревизию локального патча, Android SDK, Python, NSIS и вспомогательных программ.
- Подписываются версия, имя и BLAKE3 файла. Встроенный публичный ключ проверяет отдельную подпись. Сравнение semver отклоняет более старую версию и переход stable → pre-release. Автоматического загрузчика и общего удалённого манифеста нет. Для ручного запуска вне приложения ограничение версий не действует. SHA-256 служит сверке передачи. Для первой установки нужен независимый доверенный источник. Authenticode и производственный ключ Android отсутствуют. Тестовая подпись APK не пригодна для объявления доверенного издателя.

---

## Historical review · 0.5.0-beta.1

26 December 2026. Developer review, dependency tools and local regression tests. No third-party certification, penetration test or guarantee of absence of defects. [Threat assumptions](THREAT_MODEL.md) and [release evidence](RELEASE_REPORT.md) are part of this assessment.

## Findings and disposition

| Priority | Finding and action | Evidence or open question |
| --- | --- | --- |
| P0 · fixed dependency | RustSec flagged stack exhaustion in deeply nested bencode decoded by `serde_bencode` 0.2.4, pulled in by n0-mainline for DHT. Updated only that registry package to 0.2.5. | [RUSTSEC-2026-0715](https://rustsec.org/advisories/RUSTSEC-2026-0715.html). Lockfile checksum checked. No claim of demonstrated exploitation in PeerTalk. |
| P0 · Stable and store hold | No trusted Windows publisher certificate or production Android signing identity supplied. Public relay unreliable. | Local detached signatures are separate from OS signing. Full network and real-device gates remain open. |
| P1 · mitigated | Parallel transfers could each assume all free space was available. Added in-flight accounting, disk margin, quota checks, bounded chunks and receive timeouts. | Reservation exhaustion and release tested. External processes can consume disk space. Interrupted transfers must still be tested with a real disk filling up. |
| P1 · mitigated | Inconsistent names across systems and incomplete attachment checks. Reject reserved names, direction overrides, hidden paths and separators, validate tokens and exact stored length, suggest .download for unknown or risky types. | Generated paste and filename cases, truncated and extra stored bytes. Explicit export creates a new file, synchronizes writes and removes partial output on error. No automatic open or malware classification. |
| P1 · mitigated | Empty or damaged DB could look like a new profile. Check existing DB, run SQLite quick_check and preserve the missing-key refusal. | 128 isolated IDs and reopens, empty and damaged headers, legacy profile and import tests. A quick check is not a backup. |
| P1 · mitigated | Contact floods and repeated delivery. Cap new incoming transitions at 12 per minute per process, retain 20 pending cap. Replays and existing operations avoid the new gate. | Burst/retry, reordered and crossed requests, block and lost acknowledgement tests. Distributed traffic can still deny service. |
| P1 · mitigated | Update version parsing could mishandle prereleases. Strict semantic comparison, signed name, version and content digest. Installer stages and replaces the EXE on the same volume. | Failed replacement of an open EXE preserved its previous hash. No all-files transaction, automatic rollback or revocation service. |
| P2 · open | Native codec, platform APIs, Android JNI, OS key stores and transitive dependency lifecycle. | Review and test on the target devices. Keep image and media limits. Recheck advice before each build. |

## Controls reviewed

- `vault.rs` uses OS randomness through getrandom, Iroh identity keys, a public-key ID with a short transcription checksum and separately comparable fingerprint. The checksum does not establish personal identity. Existing key material is loaded through platform storage. Backup password derivation uses Argon2id. Local record sealing uses XChaCha20-Poly1305 with fresh random 24-byte nonces and associated data. No new cryptographic primitive was introduced.
- `net.rs`, `tcp.rs`, `routes.rs` and `sync.rs` separate service reachability from peer authentication. QUIC and TCP/TLS must use the intended peer identity. Contact state is checked independently. Duplicate operations, revisions, message IDs and receipts have regression tests. Signed invitations have expiry. Users must still authenticate the first exchange of fingerprints.
- Network frame header limit 65,536 bytes, body text up to 8,192 bytes, fixed 64×64 RGB avatars, files up to 32 MiB. Incoming admission semaphores use 40 QUIC and 12 TCP slots. Group declarations validate membership, ownership and revisions. SQLite payload encryption excludes indexes and local metadata. See [privacy](PRIVACY.md).
- `room.rs`, `screen.rs`, `video.rs` and audio modules retain bounded membership, preview, capture and decode checks. Group members receive their own copy. Rust unsafe blocks and FFI remain around codecs, devices, screen and platform services. Review was selective. No exhaustive memory-safety analysis, long-running coverage-guided fuzzing, OS key-store certification or proof of protocol security was performed.

## Dependency and distribution evidence

Cargo audit 0.23.0 with the local RustSec database at `bc59f0e1a`. Original scan found one advisory. Final scan with yanked-package checking enabled returned **0 vulnerabilities, 7 unmaintained warnings**, no reported yanked entries. The snapshot has a finite coverage date.

| Crate | Warning |
| --- | --- |
| bincode 2.0.1 | RUSTSEC-2025-0141 |
| chrono 0.4.46 | RUSTSEC-2026-0543 |
| pin-utils 0.1.1 | RUSTSEC-2026-0441 |
| ttf-parser 0.25.1 | RUSTSEC-2026-0192 |
| zbus_names 4.3.5 | RUSTSEC-2026-0371 |
| zvariant 5.15.1 | RUSTSEC-2026-0370 |
| zvariant_derive 5.15.1 | RUSTSEC-2026-0372 |

Cargo deny 0.22.3 passed licenses, bans and sources under deny.toml and warned on 56 duplicate-version groups. Cargo tree was inspected for duplication and the DHT path. Multiple versions include base64 and bitflags. Avoid blind upgrades of protocol, time, font and platform stacks. Review upstream replacements and re-test serialization and compatibility separately. Unused features and every native dependency have not been exhaustively reviewed. Vendored libp2p-tls emits 11 compiler warnings. [Third-party notices](THIRD_PARTY_NOTICES.md) describes the all-target inventory and remaining licensing checks.

Microsoft Defender reported both antivirus and service disabled on the test host. No local Defender verdict was obtained. No security settings were changed. No binary was submitted to public scanners. Run a local scan with current definitions on a protected machine before release, review SmartScreen and signature status and preserve the result for each exact hash. Avoid uploading private projects or dumps. See [Microsoft's scanner reference](https://learn.microsoft.com/en-us/defender-endpoint/command-line-arguments-microsoft-defender-antivirus).
