# Прогон хранения на ваших устройствах

Проверяем, переживает ли база паролей правки на телефоне, синхронизацию Google Drive и перезапуски.
Всё на выдуманных данных. **Настоящие пароли и свои базы не используйте.**

Почти всё делает программа. Она пишет, что нажать, ждёт вас и сама сохраняет результат.

## Что понадобится

| Где | Что уже должно быть | Что придётся поставить |
|---|---|---|
| Mac (Apple silicon) | приложение Google Drive, вход в ваш аккаунт | ничего |
| Windows 11 x64 | приложение Google Drive, вход в тот же аккаунт | ничего |
| Android | приложение Google Drive, тот же аккаунт | **KeePassDX** из Google Play, если его ещё нет |

Если приложения Google Drive на компьютере нет, его придётся установить: это обычная программа Google,
после прогона её можно удалить.

Программа для компьютера ничего не устанавливает. Всё лежит в одной папке, внутри есть свой Python.
Один раз она скачает KeePassXC 2.8.0 с официальной страницы выпуска, проверит контрольную сумму и
распакует в ту же папку. Сборка не подписана, поэтому система может предупредить о неизвестном разработчике.

Начните с Mac или с Windows, порядок не важен. **Шаги с телефоном нужны только на одном из компьютеров.**

## 1. Скачать (на каждом компьютере)

Координатор пришлёт две вещи:

- **ссылку на запуск** на GitHub;
- **SHA** — 40 знаков, номер проверенной версии.

Откройте ссылку, войдите в GitHub. Внизу страницы, в разделе **Artifacts**, скачайте:

- на Mac: `pepper-vault-chain-macos-unsigned`;
- на Windows: `pepper-vault-chain-windows-unsigned`.

Файлы хранятся на GitHub только 3 дня. Если их там уже нет, напишите координатору: запуск повторят.

## 2. Mac

Откройте программу **Терминал**. Копируйте блоки по одному и нажимайте Enter.

Распаковать (если Safari уже распаковал архив сам, вторую строку замените на
`cp -R ~/Downloads/pepper-vault-chain-macos-unsigned/. pv-download/`):

```bash
cd ~/Downloads && rm -rf pv-download && mkdir pv-download
unzip -q pepper-vault-chain-macos-unsigned.zip -d pv-download
tar -xzf pv-download/pepper-vault-device-macos/pepper-vault-device-macos.tar.gz -C /Users/Shared
cat /Users/Shared/pv-device-kit/kit.json
```

Должна появиться строка с `"commit": "…"`. **Эти 40 знаков должны совпасть с присланным SHA.**
Если не совпали, ничего не запускайте и напишите координатору.

Запустить:

```bash
xattr -dr com.apple.quarantine /Users/Shared/pv-device-kit 2>/dev/null; /Users/Shared/pv-device-kit/pv.sh
```

Если macOS спросит, можно ли Терминалу доступ к файлам Google Drive, разрешите.

## 3. Windows 11

Откройте **PowerShell** (обычный, не от администратора).

```powershell
cd $env:USERPROFILE\Downloads
Expand-Archive pepper-vault-chain-windows-unsigned.zip -DestinationPath pv-download -Force
tar -xzf pv-download\pepper-vault-device-windows\pepper-vault-device-windows.tar.gz -C C:\Users\Public
Get-Content C:\Users\Public\pv-device-kit\kit.json
```

Сравните `commit` с присланным SHA, как на Mac. Если совпали:

```powershell
C:\Users\Public\pv-device-kit\pv.cmd
```

Если Windows покажет «Система Windows защитила ваш компьютер», нажмите «Подробнее» → «Выполнить в любом случае».

## 4. Что будет дальше

1. **Часть 1.** Испытания идут сами. Не закрывайте окно и не давайте компьютеру уснуть. Строки
   «НЕ пройдено» — тоже результат, ничего исправлять не нужно.
2. **Часть 2.** Google Drive на компьютере. Программа сама найдёт папку диска и создаст в ней папку
   `pv-device-…`. Иногда попросит открыть drive.google.com, выгрузить файл в облако, выключить Wi-Fi.
3. **Часть 3.** Телефон. Программа спросит, проходить ли её на этом компьютере. Она по шагам пишет,
   что открыть на телефоне и что изменить. Пароль всех тестовых баз на телефоне: `pv-test`.
   - Версии телефона и приложений она спросит. Где смотреть, написано в вопросе.
   - Время открытия базы измерьте секундомером три раза.

### Если что-то пошло не так

| Что видите | Что делать |
|---|---|
| Шаг не получается (нет такой кнопки, приложение ведёт себя иначе) | напишите `п`, Enter и одной строкой что случилось |
| «Изменение ещё не пришло на компьютер» | откройте Google Drive на телефоне и компьютере, подождите, нажмите Enter |
| Окно закрылось или компьютер уснул | запустите ту же команду снова: пройденные шаги не повторяются |
| «Результаты в этой папке от другой сборки» | удалите папку `results` внутри `pv-device-kit` и запустите снова |
| Красный текст и всё остановилось | сфотографируйте окно и пришлите координатору |

## 5. Что вернуть

В конце появится строка **ГОТОВО** и путь к файлу:

- Mac: `/Users/Shared/pv-device-kit/results/pv-results-macos-arm64.zip`
- Windows: `C:\Users\Public\pv-device-kit\results\pv-results-windows11-x64.zip`

Пришлите координатору **оба файла** (Mac и Windows). Внутри только выдуманные базы, версии программ,
модель телефона и журналы, из которых убраны имя пользователя, адрес почты и пути к вашим папкам.

## 6. Убрать за собой

Программа сама предложит удалить тестовую папку из Google Drive. Когда файл результатов отправлен:

Mac:

```bash
rm -rf /Users/Shared/pv-device-kit ~/Downloads/pv-download ~/Downloads/pepper-vault-chain-macos-unsigned*
```

Windows:

```powershell
Remove-Item -Recurse -Force C:\Users\Public\pv-device-kit, $env:USERPROFILE\Downloads\pv-download, $env:USERPROFILE\Downloads\pepper-vault-chain-windows-unsigned.zip
```

Телефон: в KeePassDX уберите тестовые базы из списка недавних. Если ставили KeePassDX только ради прогона,
удалите приложение. Проверьте, что папки `pv-device-…` нет в Google Drive и в его корзине.

## 7. iPhone — для другого человека

Этот раздел проходит участник, у которого есть iPhone. Нужны бесплатные приложения **KeePassium** и
**Google Drive** (их придётся установить, если нет) и свой аккаунт Google. Если участника нет, раздел
пропустите: в записи будет честное «не проверено».

1. Скачайте тестовую базу. Вместо `SHA` подставьте присланные 40 знаков:
   `https://github.com/ITSalt/PepperSkills/raw/SHA/products/pepper-vault/prototypes/storage/compat/references/v41.kdbx`
2. Загрузите файл в свой Google Drive.
3. В KeePassium откройте этот файл из Google Drive. Пароль: `synthetic-marker-passphrase-v41`.
4. Откройте запись `marker-title`, в поле имени пользователя напишите `phone-edit`, сохраните.
5. Закройте KeePassium (смахните из списка приложений), откройте снова и посмотрите на это поле.
6. Подождите, пока файл загрузится, скачайте его из Google Drive и назовите `after.kdbx`.
7. Заполните файл [iphone-answers.json](iphone-answers.json) и переименуйте копию в `answers.json`:
   - `ios`, `model`, `keepassium`, `drive` — версии и модель;
   - `reread` — что было после перезапуска: `new` (видно `phone-edit`), `old` (старое значение) или
     `error` (база не открылась).
8. Пришлите `after.kdbx` и `answers.json` координатору.

## Для того, кто принимает файлы

На Linux, из каталога `prototypes/storage`, после `cargo build --locked --release`:

```bash
python3 -B device/intake.py --commit SHA --out device-evidence pv-results-*.zip
```

Если есть прогон iPhone, добавьте `--iphone КАТАЛОГ`. Команда сама заново читает и сравнивает базы,
пишет `runs.json`, журналы и краткий вывод `summary.md`. Изменённый, повреждённый или чужой комплект она
не принимает и ничего не записывает. Пропущенный шаг становится записью `BLOCKED` с причиной. Код выхода:
0 — все записи `PASS`, 1 — есть `FAIL` или `BLOCKED`, 2 — комплект отклонён.
