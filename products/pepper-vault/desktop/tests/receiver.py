#!/usr/bin/env python3
"""In place of the receiver on a server, for tests over a real sshd. No part of a build.

It answers as the receiver does and replaces the file, but it needs no root, no systemd
and no account of its own. What it knows is in `receiver` in the home directory. `next`
there says what happens to the next delivery, once:

  rejected  the file was changed by hand
  early     it ends before it takes anything
  cut       it does its work, and the answer is lost
  never     nothing arrives, and there is no answer

`gone` there means that the target was removed, and while `slow` is there a plan waits.
"""
import getpass
import hashlib
import json
import os
import sys
import time


def fields(path):
    try:
        with open(path, encoding='ascii') as file:
            return dict(line.rstrip('\n').split('=', 1) for line in file)
    except FileNotFoundError:
        return {}


def add(name, options):
    state = os.path.join(os.environ['HOME'], 'receiver')
    wanted = dict(zip(options[::2], options[1::2]))
    print('It has these names:', ', '.join(fields(wanted['--file'])) or 'none')
    if input('Write yes to go on: ') != 'yes':
        sys.exit('nothing was changed')
    with open(os.path.join(state, 'host.pub'), encoding='ascii') as file:
        host = ' '.join(file.read().split()[:2])
    line = json.dumps({
        'target_id': name, 'account': getpass.getuser(), 'service': wanted['--user'],
        'path': wanted['--file'], 'host_key': host,
    }, separators=(',', ':'))
    own = os.path.join(state, name)
    with open(own + '.py', 'w', encoding='utf-8') as file, open(__file__, encoding='utf-8') as this:
        file.write(this.read())
    with open(own, 'w', encoding='utf-8') as file:
        file.write(line)
    # Next to those that are there: each target has a key of its own.
    with open(os.path.join(state, 'authorized'), 'a', encoding='ascii') as file:
        file.write(f'restrict,command="python3 {own}.py serve {own}" {wanted["--key"]}\n')
    print(f'\n{name} is ready. Give this line to Pepper Vault:\n{line}')


def serve(own):
    folder = os.path.dirname(own)
    place = lambda name: os.path.join(folder, name)
    operation, digest = os.environ['SSH_ORIGINAL_COMMAND'].split()
    with open(place('calls'), 'a', encoding='ascii') as file:
        file.write(operation + '\n')
    with open(own, encoding='utf-8') as file:
        line = file.read()
    if digest != hashlib.sha256(line.encode()).hexdigest() or os.path.exists(place('gone')):
        sys.exit(3)
    path = json.loads(line)['path']
    known = {'revision': 7, 'ended': {}}
    if os.path.exists(own + '.json'):
        with open(own + '.json', encoding='utf-8') as file:
            known = json.load(file)

    def note():
        with open(own + '.json', 'w', encoding='utf-8') as file:
            json.dump(known, file)

    def answer(value):
        print(json.dumps(value))

    then = ''
    if operation == 'apply':
        if os.path.exists(place('next')):
            with open(place('next'), encoding='ascii') as file:
                then = file.read().strip()
            os.remove(place('next'))
        if then == 'early':
            sys.exit(1)
        print('ready', flush=True)
    asked = json.loads(sys.stdin.read())
    request = asked['request_id']
    if operation == 'plan':
        while os.path.exists(place('slow')):
            time.sleep(0.05)
        former, names = fields(path), asked['names']
        changes = {
            'added': [name for name in names if name not in former],
            'overwritten': [name for name in names if name in former],
            'removed': [name for name in former if name not in names],
        }
        answer({
            'counts': {kind: len(all) for kind, all in changes.items()}, 'names': changes,
            'ticket': {'target_id': asked['target_id'], 'request_id': request, 'generation': '0123456789abcdef' * 2 + '-1'},
            'expected_revision': known['revision'],
        })
    elif operation == 'apply':
        if then == 'never':
            sys.exit(1)
        if asked['expected_revision'] != known['revision']:
            return answer({'error': 'Conflict'})
        outcome = 'Rejected' if then == 'rejected' else 'Applied'
        if outcome == 'Applied':
            with open(path, 'w', encoding='ascii') as file:
                file.writelines(f'{name}={value}\n' for name, value in asked['values'].items())
            known['revision'] += 1
        known['ended'][request] = {'outcome': outcome, 'revision': known['revision']}
        note()
        if then != 'cut':
            answer(known['ended'][request])
    elif operation == 'receipt':
        answer(known['ended'].get(request, {'error': 'NotFound'}))
    else:
        answer('acknowledged')


if len(sys.argv) > 2 and sys.argv[1] == 'add':
    add(sys.argv[2], sys.argv[3:])
elif len(sys.argv) == 3 and sys.argv[1] == 'serve':
    serve(sys.argv[2])
else:
    sys.exit('usage: receiver add NAME --user SERVICE --file FILE --key KEY')
