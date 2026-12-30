// Every text of the page, each in Russian and in English. The keys under
// "failure" are the codes of logic/src/failure.rs: what happened, whether the
// data is intact, what to do.
const texts = {
  preview: ['Предварительная сборка: только выдуманные данные', 'Preview build: invented data only'],
  standin: ['Шифрование в этой сборке ещё не подключено: файл базы читается без фразы.',
    'This build does not encrypt yet: the database file can be read without the phrase.'],
  language: ['English', 'Русский'],
  close: ['Скрыть', 'Dismiss'],
  details: ['Подробности для сообщения об ошибке', 'Details for a defect report'],
  working: ['Работаю с базой. Это может занять несколько секунд…', 'Working on the database. This can take a few seconds…'],
  saving: ['Сохраняю. Не закрывайте окно…', 'Saving. Keep the window open…'],
  opening: ['Открываю базу…', 'Opening the database…'],
  creating: ['Создаю базу…', 'Creating the database…'],
  comparing: ['Сравниваю версии…', 'Comparing the versions…'],

  start_title: ['Ваши базы', 'Your databases'],
  start_empty: ['Здесь появятся базы, которые вы создадите или откроете.', 'Databases that you create or open will be listed here.'],
  create_new: ['Создать базу', 'Create a database'],
  open_file: ['Открыть файл', 'Open a file'],
  recent: ['Последние базы', 'Recent databases'],
  forget: ['Убрать «{name}» из списка. Файл останется', 'Remove “{name}” from the list. The file stays'],
  forget_short: ['Убрать', 'Remove'],

  new_title: ['Новая база «{name}»', 'New database “{name}”'],
  locked_title: ['База «{name}» закрыта', 'Database “{name}” is locked'],
  folder: ['Папка: {folder}', 'Folder: {folder}'],
  new_about: ['Базу открывает только фраза. Восстановить забытую фразу нельзя, и без неё не помогут и копии.',
    'Only the phrase opens the database. A forgotten phrase cannot be recovered, and copies do not help without it.'],
  new_backup: ['Резервной копии пока нет. Прежние версии хранятся на этом компьютере, поэтому сами скопируйте файл базы в другое место.',
    'There is no backup yet. Earlier versions are kept on this computer, so copy the database file to another place yourself.'],
  phrase: ['Фраза', 'Phrase'],
  phrase_new: ['Фраза, не короче 8 знаков', 'Phrase, at least 8 characters'],
  phrase_again: ['Фраза ещё раз', 'Phrase once more'],
  phrases_differ: ['Фразы не совпали. Введите их ещё раз.', 'The phrases differ. Enter them again.'],
  create: ['Создать', 'Create'],
  unlock: ['Открыть', 'Unlock'],
  back: ['Назад', 'Back'],

  search: ['Поиск', 'Search'],
  groups: ['Группы', 'Groups'],
  entries: ['Записи', 'Entries'],
  all: ['Все записи', 'All entries'],
  bin: ['Корзина', 'Recycle bin'],
  untitled: ['Без названия', 'Untitled'],
  add: ['Новая запись', 'New entry'],
  lock: ['Заблокировать', 'Lock'],
  none: ['Записей нет', 'No entries'],
  none_found: ['Ничего не найдено', 'Nothing found'],
  more: ['Показаны первые {shown} из {total}. Уточните поиск.', 'The first {shown} of {total}. Refine the search.'],
  pick_entry: ['Выберите запись слева или создайте новую.', 'Pick an entry on the left or create one.'],
  locked_now: ['База закрыта', 'The database is locked'],

  Title: ['Название', 'Title'],
  UserName: ['Имя пользователя', 'User name'],
  Password: ['Пароль', 'Password'],
  URL: ['Адрес', 'Address'],
  Notes: ['Заметка', 'Notes'],
  empty: ['не заполнено', 'empty'],
  hidden: ['скрыто', 'hidden'],
  show: ['Показать', 'Show'],
  hide: ['Скрыть', 'Hide'],
  copy: ['Копировать', 'Copy'],
  of_field: ['{action}: {field}', '{action}: {field}'],
  copied: ['Скопировано: {field}. Буфер очистится через {seconds} с. Программы с историей буфера могут сохранить значение у себя.',
    'Copied: {field}. The clipboard is cleared in {seconds} s. Programs that keep a clipboard history may hold on to it.'],
  cleared: ['Буфер обмена больше не хранит скопированное значение', 'The clipboard no longer holds the copied value'],
  attachments: ['Вложения (здесь их пока нельзя открыть): {names}', 'Attachments (cannot be opened here yet): {names}'],
  modified: ['Изменено {time}', 'Changed {time}'],
  edit: ['Изменить', 'Edit'],
  remove: ['Удалить', 'Delete'],
  remove_ask: ['Переместить запись в корзину?', 'Move this entry to the recycle bin?'],
  remove_yes: ['В корзину', 'Move to bin'],
  cancel: ['Отмена', 'Cancel'],
  in_bin: ['Запись в корзине. Вернуть её в этой сборке нельзя.', 'This entry is in the recycle bin. This build cannot restore it.'],
  removed: ['Запись перемещена в корзину', 'The entry is in the recycle bin'],
  saved: ['Сохранено', 'Saved'],
  save: ['Сохранить', 'Save'],
  edit_title: ['Изменить запись', 'Edit entry'],
  unchanged: ['Пароль останется прежним, если поле пустое.', 'The password stays as it is while this field is empty.'],
  clear_password: ['Удалить пароль', 'Remove the password'],
  no_changes: ['Изменений нет', 'Nothing has changed'],
  unsaved: ['Есть несохранённые изменения. Нажмите «Сохранить» или «Отмена».', 'There are unsaved changes. Choose Save or Cancel.'],
  generate: ['Создать пароль', 'Generate a password'],
  length: ['Длина', 'Length'],
  lower: ['Строчные буквы', 'Lower case'],
  upper: ['Заглавные буквы', 'Upper case'],
  digits: ['Цифры', 'Digits'],
  symbols: ['Знаки', 'Symbols'],

  read_only: ['Базу можно только читать: {cause}.', 'This database can only be read: {cause}.'],
  public_data: ['в открытой части файла есть чужие данные', 'the unencrypted part of the file holds data of another program'],
  unknown_content: ['в ней есть данные, которые программа не знает', 'it holds content that this program does not know'],
  profile: ['она зашифрована с другими настройками', 'it is encrypted with other settings'],
  loss: ['при сохранении часть данных потерялась бы', 'saving would lose a part of the data'],

  versions_title: ['Выберите версию базы «{name}»', 'Choose a version of “{name}”'],
  versions_about: ['Файл базы не тот, который эта программа сохранила последним: его изменила другая программа или синхронизация, либо сохранение прервалось. Ничего не стёрто. Выберите, какая версия станет базой. Остальные останутся в копиях на этом компьютере.',
    'The file is not the one that this program saved last: another program or a synchronization changed it, or a save was interrupted. Nothing was erased. Choose the version that becomes the database. The others stay in the copies on this computer.'],
  versions_draft: ['Ваша правка ещё не сохранена. После выбора вы вернётесь к ней.', 'Your change is not saved yet. You return to it after the choice.'],
  version_accepted: ['Последняя версия этой программы', 'The last version of this program'],
  version_disk: ['Версия, которая сейчас в файле', 'The version that is in the file now'],
  version_both: ['Версия в файле, она же последняя версия этой программы', 'The version in the file, also the last one of this program'],
  version_other: ['Ещё одна версия', 'Another version'],
  version_differs: ['По сравнению с последней версией этой программы: добавлено записей {added}, удалено {removed}, изменено {changed}.',
    'Compared with the last version of this program: {added} entries added, {removed} removed, {changed} changed.'],
  version_closed: ['Эта версия не открывается вашей фразой, выбрать её нельзя.', 'Your phrase does not open this version, so it cannot be chosen.'],
  version_choose: ['Выбрать эту версию', 'Choose this version'],
  version_done: ['Версия выбрана, база открыта', 'The version is chosen and the database is open'],

  saved_no: ['Правка не сохранена.', 'The change was not saved.'],
  saved_yes: ['Правка сохранена.', 'The change was saved.'],
  saved_unknown: ['Неизвестно, сохранена ли правка.', 'It is not known whether the change was saved.'],
  failure: {
    busy: ['Предыдущее действие ещё не закончилось. Подождите и повторите.', 'The previous action is still running. Wait and try again.'],
    not_open: ['База закрыта. Откройте её фразой и повторите.', 'The database is locked. Unlock it with your phrase and try again.'],
    internal: ['Ошибка программы. Файл базы цел. Повторите, а если не поможет, закройте программу и откройте снова.', 'A defect of the program. The database file is intact. Try again, and if that does not help, restart the program.'],
    short_phrase: ['Фраза слишком короткая. Нужно не меньше 8 знаков, лучше несколько случайных слов.', 'The phrase is too short. Use at least 8 characters, better a few random words.'],
    exists: ['В этой папке уже есть файл с таким именем. Он не изменён. Выберите другое имя.', 'This folder already has a file of that name. It was not changed. Choose another name.'],
    similar_name: ['Рядом лежит база с похожим началом имени: {detail}. Программа приняла бы одну из них за копию другой. Выберите другое имя или папку.', 'A database next to it has a name that begins alike: {detail}. The program would take one for a copy of the other. Choose another name or folder.'],
    wrong_phrase: ['Фраза не подошла, или файл повреждён. Файл не изменён. Проверьте раскладку и регистр и введите фразу ещё раз.', 'The phrase is wrong, or the file is damaged. The file was not changed. Check the keyboard layout and the case and try again.'],
    damaged: ['Это не база KDBX, или файл повреждён. Он не изменён. Откройте резервную копию.', 'This is not a KDBX database, or the file is damaged. It was not changed. Open a backup.'],
    unsupported: ['Базу такого вида программа не читает. Файл не изменён. Откройте его в той программе, где он создан.', 'The program cannot read this kind of database. The file was not changed. Open it in the program that made it.'],
    too_large: ['База или значение больше допустимого размера. Файл не изменён.', 'The database or a value is above the size limit. The file was not changed.'],
    read_only: ['Базу можно только читать: при сохранении часть данных могла бы потеряться. Файл не изменён.', 'This database can only be read: saving could lose a part of it. The file was not changed.'],
    not_found: ['Такой записи или поля уже нет. Обновите список поиском.', 'This entry or field is no longer there. Refresh the list with a search.'],
    invalid_edit: ['Такую правку база не принимает. Файл не изменён. Проверьте, нет ли в тексте необычных знаков.', 'The database does not accept this change. The file was not changed. Check the text for unusual characters.'],
    check_failed: ['Проверка перед записью не сошлась, поэтому файл оставлен прежним. Повторите. Если не поможет, сообщите об ошибке.', 'The check before writing failed, so the file was left as it was. Try again. If that does not help, report a defect.'],
    used_elsewhere: ['С этой базой работает другая программа или второе окно Pepper Vault. Закройте его и повторите. Файл не изменён.', 'Another program or a second Pepper Vault window uses this database. Close it and try again. The file was not changed.'],
    changed_elsewhere: ['Файл базы изменила другая программа. Он не перезаписан, обе версии целы. Выберите нужную.', 'Another program changed the database file. It was not overwritten, and both versions are intact. Choose the one you need.'],
    conflict_copy: ['Рядом с базой лежит файл с похожим именем. Возможно, это копия, которую создала синхронизация. Обе целы. Переместите лишний файл в другую папку и повторите. Имя файла есть в подробностях.', 'A file with a similar name lies next to the database. It may be a copy made by a synchronization. Both are intact. Move the other file to another folder and try again. The details name it.'],
    others_can_change: ['Этот файл могут менять другие пользователи компьютера, поэтому база не открыта. Переместите её в свою папку, например «Документы».', 'Other users of this computer can change this file, so it was not opened. Move it to a folder of your own, such as Documents.'],
    folder_missing: ['Папки с базой нет. Если она на внешнем диске, подключите его и повторите.', 'The folder of the database is gone. If it is on an external drive, connect it and try again.'],
    file_missing: ['Файла базы нет на месте. Верните его из корзины системы или резервной копии и повторите.', 'The database file is gone. Bring it back from the system trash or a backup and try again.'],
    file_unreadable: ['Файл базы не читается. Он не изменён. Проверьте права на файл и повторите.', 'The database file cannot be read. It was not changed. Check its permissions and try again.'],
    in_cloud: ['Файл пока только в облаке. Скачайте его на компьютер и повторите.', 'The file is only in the cloud. Download it to this computer and try again.'],
    state_unusable: ['Служебные данные программы об этой базе не читаются. Сам файл базы цел. Сделайте его копию и сообщите об ошибке.', 'The program cannot use its own records about this database. The database file is intact. Copy it and report a defect.'],
    disk: ['Система не дала записать или прочитать файл. Прежняя версия цела. Проверьте свободное место и права на папку и повторите.', 'The system refused to read or write the file. The former version is intact. Check the free space and the permissions of the folder and try again.'],
    saved_not_finished: ['Новая версия записана, но один из последних шагов не удался. Заблокируйте базу и откройте снова.', 'The new version is written, but one of the last steps failed. Lock the database and open it again.'],
    maybe_saved: ['Запись прервалась на последних шагах. Прежняя версия есть в копиях. Заблокируйте базу и откройте снова: программа покажет, что в файле.', 'Writing stopped at one of the last steps. The former version is in the copies. Lock the database and open it again: the program will show what the file holds.'],
    version_gone: ['Этой версии больше нет. Посмотрите список ещё раз.', 'This version is no longer there. Look at the list again.'],
    too_many_versions: ['Накопилось слишком много чужих версий, которые ждут решения. Файл не изменён. Сообщите об ошибке.', 'Too many versions of other programs wait for a decision. The file was not changed. Report a defect.'],
    recipe: ['Выберите хотя бы один вид знаков и длину от 8 до 128.', 'Choose at least one kind of characters and a length from 8 to 128.'],
    clipboard: ['Буфер обмена занят другой программой. Значение не скопировано. Повторите.', 'Another program holds the clipboard. Nothing was copied. Try again.'],
    lost: ['Окно потеряло связь с программой. Закройте его и откройте снова.', 'The window lost its connection to the program. Close it and open it again.'],
  },
};

let column = 1;

export function speak(language) {
  column = language === 'ru' ? 0 : 1;
  document.documentElement.lang = language;
}

function fill(text, values) {
  return text.replace(/\{(\w+)\}/g, (_, name) => values[name] ?? '');
}

export function t(key, values = {}) {
  return fill(texts[key][column], values);
}

export function failureText(code, values = {}) {
  return fill((texts.failure[code] ?? texts.failure.internal)[column], values);
}

export const all = texts;
