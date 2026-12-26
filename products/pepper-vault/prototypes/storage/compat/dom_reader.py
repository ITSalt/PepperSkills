"""Independent offset-based KDBX decoder and DOM projection for fixture checks."""
import base64
import hashlib
import hmac
import json
import struct
from xml.dom import minidom
import zlib

from primitives import cipher, derive


def text_content(element):
    return "".join(c.data for c in element.childNodes
                   if c.nodeType in (c.TEXT_NODE, c.CDATA_SECTION_NODE))


def read(data, password, keyfile=None):
    def number(buf, offset):
        return struct.unpack_from("<I", buf, offset)[0]

    def require(condition, reason):
        if not condition:
            raise ValueError(reason)

    require(data[:8] == b'\x03\xd9\xa2\x9a\x67\xfb\x4b\xb5', "signature")
    pos = 12
    outer = {}
    while 0 not in outer:
        kind, length = struct.unpack_from("<BI", data, pos)
        outer[kind] = data[pos+5:pos+5+length]
        pos += length + 5
    header = data[:pos]
    require(hashlib.sha256(header).digest() == data[pos:pos+32], "digest")
    params = outer[11]
    i = 2
    settings = {}
    while params[i]:
        datatype = params[i]
        n = number(params, i+1)
        label = params[i+5:i+5+n].decode()
        j = i + 5 + n
        i = j + 4 + number(params, j)
        value = params[j+4:i]
        settings[label] = value if datatype == 66 else int.from_bytes(value, "little")
    require(outer[2] == bytes.fromhex("31C1F2E6BF714350BE5805216AFC5AFF")
            and settings["$UUID"] == bytes.fromhex("9E298B1956DB4773B23DFC3EC6F0A1E6")
            and settings["V"] == 19, "profile")
    composite = hashlib.sha256(hashlib.sha256(password).digest())
    if keyfile:
        doc = minidom.parseString(keyfile)
        item = doc.getElementsByTagName("Data")[0]
        component = bytes.fromhex(text_content(item))
        require(bytes.fromhex(item.getAttribute("Hash")) ==
                hashlib.sha256(component).digest()[:4], "keyfile")
        composite.update(component)
    key = derive(composite.digest(), settings["S"], settings["M"], settings["I"], settings["P"])
    master = outer[4] + key
    secret = hashlib.sha512(master + bytes([1])).digest()
    auth = hashlib.sha512(bytes([255])*8 + secret).digest()
    require(hmac.new(auth, header, hashlib.sha256).digest() == data[pos+32:pos+64],
            "authentication")
    pos += 64
    chunks = []
    while True:
        require(pos + 36 <= len(data), "truncated")
        length = number(data, pos+32)
        stop = pos + 36 + length
        require(stop <= len(data), "truncated")
        counter = struct.pack("<Q", len(chunks))
        auth = hashlib.sha512(counter + secret).digest()
        tag = hmac.new(auth, counter, hashlib.sha256)
        tag.update(data[pos+32:stop])
        require(tag.digest() == data[pos:pos+32], "authentication")
        chunks.append(data[pos+36:stop])
        pos = stop
        if not length:
            break
    require(pos == len(data), "trailing data")
    body = cipher(b''.join(chunks), hashlib.sha256(master).digest(), outer[7])
    if number(outer[3], 0):
        body = zlib.decompress(body, 31)
    pos = 0
    blobs = {}
    while True:
        tag = body[pos]
        end = pos + 5 + number(body, pos+1)
        require(end <= len(body), "truncated")
        if tag == 0:
            break
        if tag == 2:
            stream = hashlib.sha512(body[pos+5:end]).digest()
        elif tag == 3:
            content = memoryview(body)[pos+6:end]
            blobs[str(len(blobs))] = {"sha256": hashlib.sha256(content).hexdigest(),
                                      "flags": body[pos+5]}
        pos = end
    xml = body[end:]
    require(b'<!DOCTYPE' not in xml, "doctype")
    tree = minidom.parseString(xml).documentElement
    # Consume the protected values in document order, including history.
    values = [v for v in tree.getElementsByTagName("*") if v.getAttribute("Protected") == "True"]
    encrypted = [base64.b64decode(text_content(v)) for v in values]
    plaintext = cipher(b"".join(encrypted), stream[:32], bytes(4) + stream[32:44], stream=True)
    decoded = {}
    offset = 0
    for element, raw in zip(values, encrypted):
        decoded[element] = plaintext[offset:offset+len(raw)].decode()
        offset += len(raw)

    def project(element):
        obj = {}
        for attr, value in element.attributes.items():
            if attr == "Ref":
                obj["content"] = blobs[value]
            else:
                obj["@" + attr] = value
        children = [child for child in element.childNodes if child.nodeType == child.ELEMENT_NODE]
        text = decoded[element] if element in decoded else text_content(element)
        if text and (not children or text.strip()):
            obj["text"] = text
        order = []
        names = []
        keyed = {}
        for child in children:
            tag = child.tagName
            index = names.count(tag)
            names.append(tag)
            child_data = project(child)
            parent = element.tagName
            identity = None
            if tag in {"Binary", "String"} or (tag == "Item" and parent == "CustomData"):
                identity = "Key"
            elif ((tag == "Entry" and parent == "Group")
                  or (tag == "Group" and parent in {"Group", "Root"})
                  or (tag == "Icon" and parent == "CustomIcons")
                  or (tag == "DeletedObject" and parent == "DeletedObjects")):
                identity = "UUID"
            if identity:
                label = child_data[identity].get("text", "") if identity in child_data else None
                if tag == "String":
                    order.append(label)
                keyed.setdefault(f"{tag}[{label}]", []).append(child_data)
                continue
            if index > 0 or tag in {"Group", "Entry"}:
                tag = f"{tag}[{index}]"
            require(tag not in obj, "duplicate key")
            obj[tag] = child_data
        # Only siblings sharing an identity need a deterministic tie-break.
        for name, values in keyed.items():
            if len(values) > 1:
                values = sorted(values, key=lambda value: json.dumps(value, sort_keys=True))
            obj[name] = values[0]
            for number, value in enumerate(values[1:], 1):
                obj[f"{name}#{number}"] = value
        if order:
            obj["field-order"] = order
        return obj

    return {"schema": 1, tree.tagName: project(tree),
            "header": {"version": number(data, 8), "public": outer.get(12, b"").hex()}}
