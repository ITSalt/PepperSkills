"""Edits through the guard. Each one must change its own place and nothing else.

The place of every edit is written out here by hand, apart from the prediction
in policy.py, and compared with what both Python readers find in the file that
the codec wrote. Synthetic data only.
"""
from base64 import b64decode, b64encode
from copy import deepcopy
import gzip
from hashlib import sha256
from io import BytesIO
from random import Random
from unittest import TestCase
from unittest.mock import patch
from xml.etree import ElementTree as ET

import adapter
import container
import corpus
import dom_reader
from policy import comparison_snapshot, kdbx_time
import primitives
import reader
from snapshot import compare

NOW = 1798500000
WRITABLE = ("v40", "v41", "keepassxc", "no-bin", "empty", "empty-values", "keyfile")
TEXTS = ("marker-plain", "", "marker-юникод-値", "marker first\nsecond\r\nthird", " marker spaces ", "marker<&>\"'")


def setUpModule():
    # Both readers ask the same primitive for the same key many times here.
    # Answer repeats from memory: it is a third of the time of this suite.
    global _patches
    keys = {}

    def derive(*inputs):
        if inputs not in keys:
            keys[inputs] = primitives.derive(*inputs)
        return keys[inputs]

    _patches = [patch.object(module, "derive", derive) for module in (reader, dom_reader)]
    for item in _patches:
        item.start()


def tearDownModule():
    for item in _patches:
        item.stop()


def reading(data, password, keyfile):
    """What the two readers agree on, without the codec."""
    return comparison_snapshot(corpus.agree(data, password, keyfile))


def pointer(keys):
    return "".join("/" + key.replace("~", "~0").replace("/", "~1") for key in keys)


def label(uuid):
    return b64encode(uuid).decode()


def objects(snapshot, kind):
    """Live entries or groups as (keys, node, keys of the group above)."""
    def walk(node, keys):
        for name, child in node.items():
            if not isinstance(child, dict) or not name.startswith(("Group[", "Entry[")):
                continue
            if name.startswith(kind):
                yield keys + [name], child, keys
            if name.startswith("Group["):
                yield from walk(child, keys + [name])

    return list(walk(snapshot["KeePassFile"]["Root"], ["KeePassFile", "Root"]))


def members(before, after):
    """Changes between two leaves such as a Value."""
    return {(key, "added" if key not in before else "removed" if key not in after else "changed")
            for key in before.keys() | after.keys() if before.get(key) != after.get(key)}


def leaf(text, protected=False):
    return ({"@Protected": "True"} if protected else {}) | ({"text": text} if text else {})


class Edited(TestCase):
    """One open database and the checks of a single edit."""

    def start(self, data, password, keyfile=None):
        self.source = data, password, keyfile
        self.db = adapter.Adapter("openvireo")
        self.revision = self.db.open(data, password, keyfile)
        self.assertIsNone(self.db.read_only_reason)
        # The starting point is a plain save, so that what the codec always
        # rewrites does not count as part of an edit.
        self.before = reading(self.db.save(self.revision), password, keyfile)

    def advance(self):
        """Go on from the file that the last edit gave."""
        self.source = self.data, *self.source[1:]
        self.revision = self.db.open(*self.source)
        self.assertIsNone(self.db.read_only_reason)
        self.before = self.after

    def read(self, uuid, key, value):
        """The codec releases what was set, from the new file."""
        self.assertEqual(self.db.read_entry(uuid, key), value)

    def apply(self, operations, now=NOW):
        """Edit, read the result independently and return the differences outside histories."""
        _, password, keyfile = self.source
        data = self.db.edit(self.revision, operations, now)
        self.assertEqual(sha256(self.source[0]).digest(), self.revision)
        self.after = reading(data, password, keyfile)
        self.data = data
        found = {(item["path"], item["change"]) for item in compare(self.before, self.after, allowed=[])}
        # The adapter reports the same paths against its own plain save. So
        # a plain save of an edited file changes nothing further.
        self.assertEqual(found, {(item["path"], item["change"]) for item in self.db.differences})
        return found

    def entry(self, snapshot, uuid):
        found = [item for item in objects(snapshot, "Entry[") if item[0][-1] == f"Entry[{label(uuid)}]"]
        self.assertEqual(len(found), 1)
        return found[0]

    def touched(self, uuid, now, count=1):
        """What every edit of an entry leaves besides the edit itself."""
        keys, old, _ = self.entry(self.before, uuid)
        new = self.entry(self.after, uuid)[1]
        state = deepcopy(old)
        history = state.pop("History")
        limit = int(self.before["KeePassFile"]["Meta"]["HistoryMaxItems"]["text"])
        kept = [history[f"Entry[{index}]"] for index in range(len(history))] + [state]
        if count == 1:
            kept = kept[max(0, len(kept) - limit):] if limit >= 0 else kept
            self.assertEqual([new["History"][f"Entry[{index}]"] for index in range(len(new["History"]))], kept)
        else:
            self.assertEqual(len(new["History"]), len(history) + count)
        for name in ("LastModificationTime", "LastAccessTime"):
            self.assertEqual(new["Times"][name], {"text": kdbx_time(now)})
        return {(pointer(keys + ["Times", name, "text"]), "changed")
                for name in ("LastModificationTime", "LastAccessTime")
                if old["Times"][name] != new["Times"][name]}

    def outside_history(self, found, uuid):
        prefix = pointer(self.entry(self.before, uuid)[0] + ["History"])
        return {item for item in found if not item[0].startswith(prefix + "/")}

    # One method per kind of edit. Each returns after checking the place.

    def set_field(self, uuid, key, value, protected, now=NOW):
        keys, old, _ = self.entry(self.before, uuid)
        found = self.apply([("set-field", uuid, key, value, protected)], now)
        item = f"String[{key}]"
        place = self.touched(uuid, now)
        if item in old:
            place |= {(pointer(keys + [item, "Value", member]), change)
                      for member, change in members(old[item]["Value"], leaf(value, protected))}
        else:
            place |= {(pointer(keys + [item]), "added"), (pointer(keys + ["field-order"]), "changed")}
        self.assertEqual(self.outside_history(found, uuid), place)
        new = self.entry(self.after, uuid)[1]
        self.assertEqual(new[item], {"Key": leaf(key), "Value": leaf(value, protected)})
        self.assertEqual(new["field-order"], old["field-order"] + [key] * (item not in old))

    def remove_field(self, uuid, key, now=NOW):
        keys, old, _ = self.entry(self.before, uuid)
        found = self.apply([("remove-field", uuid, key)], now)
        place = self.touched(uuid, now) | {(pointer(keys + [f"String[{key}]"]), "removed"),
                                           (pointer(keys + ["field-order"]), "changed")}
        self.assertEqual(self.outside_history(found, uuid), place)
        self.assertEqual(self.entry(self.after, uuid)[1]["field-order"],
                         [name for name in old["field-order"] if name != key])

    def add_entry(self, group, values, now=NOW):
        keys = next(keys for keys, _, _ in objects(self.before, "Group[") if keys[-1] == f"Group[{label(group)}]")
        known = {item[0][-1] for item in objects(self.before, "Entry[")}
        found = self.apply([("add-entry", group, *values)], now)
        new = [item for item in objects(self.after, "Entry[") if item[0][-1] not in known]
        self.assertEqual(len(new), 1)
        self.assertEqual(found, {(pointer(keys + [new[0][0][-1]]), "added")})
        entry = new[0][1]
        uuid = b64decode(entry["UUID"]["text"])
        self.assertEqual(len(uuid), 16)
        self.assertNotIn(entry["UUID"]["text"], str(self.before))
        names = ("Title", "UserName", "Password", "URL", "Notes")
        self.assertEqual(entry["field-order"], list(names))
        for name, value in zip(names, values):
            self.assertEqual(entry[f"String[{name}]"]["Value"], leaf(value, name == "Password"))
        self.assertEqual(entry["History"], {})
        self.assertEqual(entry["Times"]["CreationTime"], {"text": kdbx_time(now)})
        self.assertFalse(any(name.startswith("Binary[") for name in entry))
        return uuid

    def remove_entry(self, uuid, now=NOW):
        keys, old, above = self.entry(self.before, uuid)
        meta = self.before["KeePassFile"]["Meta"]
        trash = meta["RecycleBinUUID"]["text"]
        inside = f"Group[{trash}]" in keys
        found = self.apply([("remove-entry", uuid)], now)
        if meta["RecycleBinEnabled"]["text"] == "True" and not inside:
            bin_keys = next(keys for keys, _, _ in objects(self.before, "Group[") if keys[-1] == f"Group[{trash}]")
            self.assertEqual(found, {(pointer(keys), "removed"), (pointer(bin_keys + [keys[-1]]), "added")})
            moved = deepcopy(self.entry(self.after, uuid)[1])
            self.assertEqual(moved["Times"].pop("LocationChanged"), {"text": kdbx_time(now)})
            self.assertEqual(moved.pop("PreviousParentGroup"), {"text": above[-1][6:-1]})
            old = deepcopy(old)
            old["Times"].pop("LocationChanged")
            old.pop("PreviousParentGroup", None)
            self.assertEqual(moved, old)
        else:
            gone = ["KeePassFile", "Root", "DeletedObjects", f"DeletedObject[{label(uuid)}]"]
            self.assertEqual(found, {(pointer(keys), "removed"), (pointer(gone), "added")})
            self.assertEqual(self.after["KeePassFile"]["Root"]["DeletedObjects"][gone[-1]],
                             {"UUID": {"text": label(uuid)}, "DeletionTime": {"text": kdbx_time(now)}})
            self.assertFalse([item for item in objects(self.after, "Entry[") if item[0][-1] == keys[-1]])

    def set_attachment(self, uuid, name, content, now=NOW):
        keys, old, _ = self.entry(self.before, uuid)
        found = self.apply([("set-attachment", uuid, name, content)], now)
        item = f"Binary[{name}]"
        value = {"content": {"flags": 1, "sha256": sha256(content).hexdigest()}}
        place = self.touched(uuid, now)
        if item in old:
            place |= {(pointer(keys + [item, "Value", "content", member]), "changed")
                      for member in ("flags", "sha256") if old[item]["Value"]["content"][member] != value["content"][member]}
        else:
            place.add((pointer(keys + [item]), "added"))
        self.assertEqual(self.outside_history(found, uuid), place)
        self.assertEqual(self.entry(self.after, uuid)[1][item], {"Key": leaf(name), "Value": value})

    def remove_attachment(self, uuid, name, now=NOW):
        keys = self.entry(self.before, uuid)[0]
        found = self.apply([("remove-attachment", uuid, name)], now)
        place = self.touched(uuid, now) | {(pointer(keys + [f"Binary[{name}]"]), "removed")}
        self.assertEqual(self.outside_history(found, uuid), place)

def some(snapshot, kind):
    keys, node, _ = objects(snapshot, kind)[0]
    return b64decode(node["UUID"]["text"])


class References(Edited):
    def attached(self):
        return [(b64decode(node["UUID"]["text"]), name[7:-1]) for _, node, _ in objects(self.before, "Entry[")
                for name in node if name.startswith("Binary[")]

    def test_every_kind_of_edit(self):
        """Each kind on each writable reference, one after another."""
        for case in WRITABLE:
            with self.subTest(case=case):
                self.start(*corpus.fixture(case))
                had = self.attached()
                values = ("marker-заголовок", "marker-user", "marker-password", "", "marker\nnotes")
                added = self.add_entry(some(self.before, "Group["), values)
                self.advance()
                self.read(added, "Password", "marker-password")
                # The first entry of the file, which is the added one in an empty file.
                uuid = some(self.before, "Entry[")
                key = self.entry(self.before, uuid)[1]["field-order"][0]
                self.set_field(uuid, key, "marker-изменено\nвторая строка", False)
                self.advance()
                self.read(uuid, key, "marker-изменено\nвторая строка")
                self.set_field(uuid, "Marker Field/~", "marker-новое поле\r\nвторая", True)
                self.advance()
                self.read(uuid, "Marker Field/~", "marker-новое поле\r\nвторая")
                self.remove_field(uuid, self.entry(self.before, uuid)[1]["field-order"][1])
                self.advance()
                self.set_attachment(uuid, "marker новое.bin", bytes(range(256)) * 3)
                self.advance()
                self.set_attachment(uuid, "marker новое.bin", b"marker-changed-content")
                self.advance()
                self.remove_attachment(uuid, "marker новое.bin")
                self.advance()
                for owner, name in had[:1]:
                    # An attachment that the file came with.
                    self.set_attachment(owner, name, b"marker-changed-content")
                    self.advance()
                    self.remove_attachment(owner, name)
                    self.advance()
                # Every live entry in turn: from a group and from the recycle bin.
                for keys, node, _ in objects(self.before, "Entry["):
                    self.remove_entry(b64decode(node["UUID"]["text"]))
                    self.advance()
                self.cases = getattr(self, "cases", 0) + bool(had)
        self.assertGreaterEqual(self.cases, 3)

    def test_values(self):
        self.start(*corpus.fixture("v41"))
        uuid = some(self.before, "Entry[")
        old = self.entry(self.before, uuid)[1]
        key = old["field-order"][0]
        protected = old[f"String[{key}]"]["Value"].get("@Protected") == "True"
        self.set_field(uuid, key, "marker-protection", not protected)
        self.advance()
        self.set_field(uuid, key, "", protected)
        self.advance()
        self.read(uuid, key, "")
        self.set_attachment(uuid, "marker-empty.bin", b"")
        self.advance()
        # Two operations in one request leave two old states.
        keys = self.entry(self.before, uuid)[0]
        found = self.apply([("set-field", uuid, "Marker", "marker-one", False),
                            ("set-attachment", uuid, "marker-two.bin", b"marker-two")])
        place = self.touched(uuid, NOW, count=2) | {
            (pointer(keys + ["String[Marker]"]), "added"), (pointer(keys + ["field-order"]), "changed"),
            (pointer(keys + ["Binary[marker-two.bin]"]), "added")}
        self.assertEqual(self.outside_history(found, uuid), place)


class Sequences(Edited):
    """Random edits one after another, each on the file that the last one gave."""

    def choices(self, rng, step):
        entries = objects(self.before, "Entry[")
        meta = self.before["KeePassFile"]["Meta"]
        text = rng.choice(TEXTS) + str(step)
        yield "add-entry", lambda: self.add_entry(
            b64decode(rng.choice(objects(self.before, "Group["))[1]["UUID"]["text"]),
            tuple(rng.choice(TEXTS) for _ in range(5)), self.now)
        if not entries:
            return
        keys, node, _ = rng.choice(entries)
        uuid = b64decode(node["UUID"]["text"])
        fields = node["field-order"]
        files = [name[7:-1] for name in node if name.startswith("Binary[")]
        yield "add-field", lambda: self.set_field(uuid, f"Marker {step}", text, rng.random() < 0.5, self.now)
        yield "add-attachment", lambda: self.set_attachment(uuid, f"marker-{step}.bin", rng.randbytes(rng.randrange(300)), self.now)
        if fields:
            key = rng.choice(fields)
            protected = node[f"String[{key}]"]["Value"].get("@Protected") == "True"
            yield "change-field", lambda: self.set_field(uuid, key, text, protected ^ (rng.random() < 0.2), self.now)
            yield "remove-field", lambda: self.remove_field(uuid, key, self.now)
        if files:
            name = rng.choice(files)
            yield "change-attachment", lambda: self.set_attachment(uuid, name, rng.randbytes(40), self.now)
            yield "remove-attachment", lambda: self.remove_attachment(uuid, name, self.now)
        inside = f"Group[{meta['RecycleBinUUID']['text']}]" in keys
        if len(entries) > 1 and (inside or meta["RecycleBinEnabled"]["text"] != "True"
                                 or any(k[-1] == f"Group[{meta['RecycleBinUUID']['text']}]"
                                        for k, _, _ in objects(self.before, "Group["))):
            yield "remove-entry", lambda: self.remove_entry(uuid, self.now)

    def run_sequence(self, case, seed, steps):
        rng = Random(f"{case}-{seed}")
        self.start(*corpus.fixture(case))
        kinds = []
        for step in range(steps):
            self.now = NOW + step * 61
            kind, action = rng.choice(list(self.choices(rng, step)))
            with self.subTest(case=case, step=step, kind=kind):
                action()
            kinds.append(kind)
            self.advance()
        return kinds

    def test_random_sequences(self):
        kinds = []
        for case, seed in (("v41", 1), ("keepassxc", 2), ("no-bin", 3)):
            kinds += self.run_sequence(case, seed, 10)
        # The fixed seeds must keep reaching every kind of edit.
        self.assertEqual(set(kinds), {"add-entry", "add-field", "add-attachment", "change-field", "remove-field",
                                      "change-attachment", "remove-attachment", "remove-entry"}, kinds)


def header_length(data):
    source = BytesIO(data)
    source.seek(12)
    list(reader.fields(source))
    return source.tell()


def rewritten(data, password, change):
    """Open a sealed file, let change edit the plain XML tree, and seal it again."""
    records, xml = container.split(container.unseal(data, password))
    key = dict(records)[2]
    tree = ET.fromstring(container.reveal(xml, key))
    change(tree)
    xml = container.protect(ET.tostring(tree, encoding="utf-8").replace(b"\r", b"&#13;"), key)
    return container.seal(data[:header_length(data)], gzip.compress(container.body(records, xml), 1), password)


class Broken(Edited):
    """A codec that edits wrongly. The guard must refuse every result."""

    shared = None

    def setUp(self):
        # An edit leaves the open database as it was, so one serves them all.
        if Broken.shared is None:
            self.start(*corpus.fixture("v41"))
            Broken.shared = self.source, self.db, self.revision, self.before
        self.source, self.db, self.revision, self.before = Broken.shared
        entries = objects(self.before, "Entry[")
        self.uuid = next(b64decode(node["UUID"]["text"]) for _, node, _ in entries if len(node["History"]) > 1)
        self.other = next(b64decode(node["UUID"]["text"]) for _, node, _ in entries if not node["History"])
        self.operations = [("set-field", self.uuid, "UserName", "marker-intended", False)]

    def refused(self, codec, where, operations=None):
        with patch.object(adapter, "_codec", codec):
            with self.assertRaisesRegex(ValueError, "^edit-mismatch$"):
                self.db.edit(self.revision, operations or self.operations, NOW)
        paths = [item["path"] for item in self.db.differences]
        self.assertTrue(any(where in path for path in paths), paths)

    def damaged(self, change):
        real = adapter._codec

        def codec(candidate, operation, data, password, keyfile, *arguments):
            output = real(candidate, operation, data, password, keyfile, *arguments)
            return rewritten(output, password, change) if operation == "edit" else output

        return codec

    def entry_node(self, tree, uuid):
        return next(node for node in tree.iter("Entry")
                    if node.findtext("UUID") == label(uuid) and node.find("History") is not None)

    def test_control_resealing_alone_is_accepted(self):
        with patch.object(adapter, "_codec", self.damaged(lambda tree: None)):
            self.db.edit(self.revision, self.operations, NOW)

    def test_edit_not_applied(self):
        real = adapter._codec

        def codec(candidate, operation, *arguments):
            return real(candidate, "save", *arguments[:3]) if operation == "edit" else real(candidate, operation, *arguments)

        self.refused(codec, "String[UserName]")

    def test_edit_applied_to_another_entry(self):
        real = adapter._codec
        script = adapter.edit_script([("set-field", self.other, "UserName", "marker-intended", False)], NOW)

        def codec(candidate, operation, *arguments):
            if operation == "edit":
                arguments = (*arguments[:3], script)
            return real(candidate, operation, *arguments)

        self.refused(codec, label(self.other).replace("/", "~1"))

    def test_another_value_written(self):
        def change(tree):
            entry = self.entry_node(tree, self.uuid)
            next(item for item in entry.findall("String") if item.findtext("Key") == "UserName").find("Value").text = "marker-other"

        self.refused(self.damaged(change), "String[UserName]/Value/text")

    def test_another_field_of_the_entry_changed(self):
        def change(tree):
            entry = self.entry_node(tree, self.uuid)
            next(item for item in entry.findall("String") if item.findtext("Key") == "Password").find("Value").text = "marker-other"

        self.refused(self.damaged(change), "String[Password]/Value/text")

    def test_protection_dropped(self):
        def change(tree):
            entry = self.entry_node(tree, self.uuid)
            del next(item for item in entry.findall("String") if item.findtext("Key") == "Password").find("Value").attrib["Protected"]

        self.refused(self.damaged(change), "String[Password]/Value/@Protected")

    def test_another_entry_changed(self):
        def change(tree):
            self.entry_node(tree, self.other).find("Times/LastAccessTime").text = kdbx_time(NOW)

        self.refused(self.damaged(change), "Times/LastAccessTime")

    def test_history_item_dropped(self):
        def change(tree):
            history = self.entry_node(tree, self.uuid).find("History")
            history.remove(history[0])

        self.refused(self.damaged(change), "/History/")

    def test_old_state_not_kept(self):
        def change(tree):
            history = self.entry_node(tree, self.uuid).find("History")
            history.remove(history[-1])

        self.refused(self.damaged(change), "/History/")

    def test_attachment_content_changed(self):
        real = adapter._codec

        def codec(candidate, operation, data, password, keyfile, *arguments):
            output = real(candidate, operation, data, password, keyfile, *arguments)
            if operation != "edit":
                return output
            records, xml = container.split(container.unseal(output, password))
            position = next(index for index, (tag, value) in enumerate(records) if tag == 3 and len(value) > 1)
            records[position] = (3, records[position][1] + b"!")
            return container.seal(output[:header_length(output)], gzip.compress(container.body(records, xml), 1), password)

        self.refused(codec, "Binary[")

    def test_attachment_removed(self):
        def change(tree):
            entry = self.entry_node(tree, self.uuid)
            entry.remove(entry.find("Binary"))

        self.refused(self.damaged(change), "Binary[")

    def test_time_not_set(self):
        old = self.entry(self.before, self.uuid)[1]["Times"]["LastModificationTime"]["text"]

        def change(tree):
            self.entry_node(tree, self.uuid).find("Times/LastModificationTime").text = old

        self.refused(self.damaged(change), "Times/LastModificationTime")

    def test_deletion_mark_dropped(self):
        def change(tree):
            deleted = tree.find("Root/DeletedObjects")
            deleted.remove(deleted[0])

        self.refused(self.damaged(change), "DeletedObjects")

    def test_metadata_changed(self):
        def change(tree):
            tree.find("Meta/DatabaseName").text = "marker-other"

        self.refused(self.damaged(change), "Meta/DatabaseName")

    def test_added_entry_takes_a_known_identity(self):
        def change(tree):
            new = next(node for node in tree.iter("Entry") if node.findtext("String/Value") == "marker-added")
            new.find("UUID").text = label(bytes(range(16)))

        operations = [("add-entry", some(self.before, "Group["), "marker-added", "", "", "", "")]
        with patch.object(adapter, "_codec", self.damaged(change)):
            self.db.edit(self.revision, operations, NOW)

        def reuse(tree):
            new = next(node for node in tree.iter("Entry") if node.findtext("String/Value") == "marker-added")
            new.find("UUID").text = tree.find("Root/DeletedObjects/DeletedObject/UUID").text

        with patch.object(adapter, "_codec", self.damaged(reuse)):
            with self.assertRaisesRegex(ValueError, "^edit-mismatch$"):
                self.db.edit(self.revision, operations, NOW)

    def test_removed_entry_not_marked(self):
        def change(tree):
            deleted = tree.find("Root/DeletedObjects")
            deleted.remove(deleted[-1])

        self.refused(self.damaged(change), "DeletedObjects", [("remove-entry", self.other)])


class Limits(Edited):
    def limited(self, items):
        data, password, _ = corpus.fixture("v41")

        def change(tree):
            tree.find("Meta/HistoryMaxItems").text = items

        return rewritten(data, password, change), password

    def test_history_limit_of_the_edited_entry(self):
        self.start(*self.limited("1"))
        uuid = next(b64decode(node["UUID"]["text"]) for _, node, _ in objects(self.before, "Entry[")
                    if len(node["History"]) > 1)
        self.set_field(uuid, "UserName", "marker-limited", False)
        self.assertEqual(len(self.entry(self.after, uuid)[1]["History"]), 1)

    def test_trimming_another_entry_is_refused(self):
        # The library applies the limit to the whole database on every edit.
        self.start(*self.limited("1"))
        other = next(b64decode(node["UUID"]["text"]) for _, node, _ in objects(self.before, "Entry[")
                     if not node["History"])
        with self.assertRaisesRegex(ValueError, "^edit-mismatch$"):
            self.db.edit(self.revision, [("set-field", other, "Title", "marker", False)], NOW)
        self.assertTrue(all("/History/" in item["path"] for item in self.db.differences), self.db.differences)
        self.assertTrue(self.db.differences)

    def test_unreadable_history_limit(self):
        # The library would write its own number over it, so nothing is saved.
        data, password = self.limited("many")
        db = adapter.Adapter("openvireo")
        revision = db.open(data, password)
        self.assertEqual(db.read_only_reason, "loss")
        uuid = some(comparison_snapshot(corpus.agree(data, password, None)), "Entry[")
        with self.assertRaisesRegex(ValueError, "^loss$"):
            db.edit(revision, [("set-field", uuid, "Title", "marker", False)], NOW)

    def test_refused_requests(self):
        self.start(*corpus.fixture("v41"))
        uuid, group = some(self.before, "Entry["), some(self.before, "Group[")
        absent = bytes(range(16))
        for code, operations, now in (
                ("edit", [], NOW),
                ("edit", [("rename", uuid)], NOW),
                ("edit", [("set-field", uuid, "A", "marker")], NOW),
                ("edit", [("set-field", uuid[:15], "A", "marker", False)], NOW),
                ("edit", [("set-field", uuid, "A", "marker", 1)], NOW),
                ("edit", [("set-attachment", uuid, "a", "marker")], NOW),
                ("edit", [("set-field", uuid, "A", "marker", False)], -1),
                ("edit", [("set-field", uuid, "A", "marker", False)], 1 << 40),
                ("edit", [("set-field", uuid, "A", "marker", False)], float(NOW)),
                ("invalid-value", [("set-field", uuid, "A", "marker\0", False)], NOW),
                ("invalid-value", [("set-field", uuid, "A\x1f", "marker", False)], NOW),
                ("invalid-value", [("set-field", uuid, "A", "marker\ud800", False)], NOW),
                ("invalid-value", [("set-attachment", uuid, "a\ufffe", b"marker")], NOW),
                ("invalid-value", [("add-entry", group, "marker\x0b", "", "", "", "")], NOW),
                ("entry", [("set-field", absent, "A", "marker", False)], NOW),
                ("entry", [("remove-entry", absent)], NOW),
                ("entry", [("set-attachment", absent, "a", b"marker")], NOW),
                ("group", [("add-entry", absent, "marker", "", "", "", "")], NOW),
                ("field", [("remove-field", uuid, "Absent")], NOW),
                ("attachment", [("remove-attachment", uuid, "absent.bin")], NOW)):
            with self.subTest(code=code, operations=operations, now=now):
                with self.assertRaisesRegex(ValueError, f"^{code}$"):
                    self.db.edit(self.revision, operations, now)
        with self.assertRaisesRegex(ValueError, "^revision$"):
            self.db.edit(bytes(32), [("remove-entry", uuid)], NOW)

    def test_read_only_database_is_not_edited(self):
        data, password, keyfile = corpus.fixture("rich")
        db = adapter.Adapter("openvireo")
        revision = db.open(data, password, keyfile)
        self.assertTrue(db.read_only_reason)
        uuid = some(comparison_snapshot(corpus.agree(data, password, keyfile)), "Entry[")
        with self.assertRaisesRegex(ValueError, f"^{db.read_only_reason}$"):
            db.edit(revision, [("set-field", uuid, "Title", "marker", False)], NOW)

    def test_recycle_bin_is_not_created(self):
        # Enabled, but absent: the library would make one with a random identity.
        data, password, _ = corpus.fixture("no-bin")

        def change(tree):
            tree.find("Meta/RecycleBinEnabled").text = "True"

        self.start(rewritten(data, password, change), password)
        with self.assertRaisesRegex(ValueError, "^unsupported-edit$"):
            self.db.edit(self.revision, [("remove-entry", some(self.before, "Entry["))], NOW)
