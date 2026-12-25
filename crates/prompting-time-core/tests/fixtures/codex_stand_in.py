#!/usr/bin/env python3
# A stand-in `codex` that Prompting Time's Codex chats on eevee's shared app-server run: `codex
# app-server`'s JSON-RPC over stdio, one object per line without a `jsonrpc` field, invented data
# only. One process serves every thread, as Codex's app-server does, each thread's turn running on
# its own until it waits for the client.
#
# What a turn does depends on its prompt's words:
# - "approve": a command and its approval request (string id approval-N; the number 7 with
#   "number", or the string "7" with "string-seven"); the item completes, or is declined, as
#   answered.
# - "file": a file change with a diff and its approval request (file-N).
# - "permissions": a permissions request for the network (permissions-N).
# - "question": a user-input request (question-N) with two questions.
# - "hold": a message delta, then holds the turn: a steer naming it adds to it and completes it;
#   an interrupt ends it interrupted. "hold approval" asks for an approval (approval-hold-N)
#   first and holds whatever the answer.
# - "early end": an approval request (approval-early-N), then completes the turn at once.
# - "fail": ends the turn failed.
# - "unknown": a notification no adapter knows and an `error` notification, then completes.
# - "children": a sub-agent (its thread, the spawn call, its turn, a command, an approval request
#   child-approval-N it waits for, its end), then the root's end. With "linger", the root ends
#   while the sub-agent's turn runs, which the adapter must interrupt.
#   Interrupted while it waits, it ends interrupted, and so does the sub-agent once interrupted.
# - "compact": the root compacts its context.
# - "stale": an earlier turn's end (turn-0) first, then as anything else.
# - "crash": exits 3 mid-turn.
# - "late": answers turn/start only once `late.release` exists beside it, after `late.ready`.
# - anything else: a streamed message, a command, a file change, then done.
# `model/list` offers stand-in-model (efforts low, medium, high, xhigh, ultra; default medium);
# `config/read` names the effort in the file `effort` beside it, else none. A thread
# `missing-thread` can't be resumed, nor any thread once while `resume.refuse` is beside it, which
# the refusal removes. `initialize` answers with the user agent in `user-agent`
# beside it, else codex-cli/0.162.1, and `--version` the version in `version`. Every message it reads goes to `log.jsonl` beside it, and
# each start's argv to `argvs`; `--version` prints `version` beside it, else 0.162.1.
import json, os, pathlib, sys, time
root = pathlib.Path(__file__).parent
if '--version' in sys.argv:
    print((root / 'version').read_text().strip() if (root / 'version').exists() else 'codex-cli 0.162.1')
    sys.exit(0)
with open(root / 'argvs', 'a') as file:
    file.write(json.dumps(sys.argv[1:]) + '\n')
(root / 'pid').write_text(str(os.getpid()))

def emit(value):
    sys.stdout.write(json.dumps(value) + '\n')
    sys.stdout.flush()
def log(message):
    with open(root / 'log.jsonl', 'a') as file:
        file.write(json.dumps(message) + '\n')
def notify(method, params):
    emit({'method': method, 'params': params})

THREADS = 0
TURNS = {}      # thread -> its running turn's generator
TURN_IDS = {}   # thread -> its running turn's id
OWNERS = {}     # server request id (as JSON) -> thread
CHILD_OF = {}   # sub-agent thread -> the thread whose turn runs it
COUNT = 0

def item(phase, thread, turn, value):
    notify('item/' + phase, {'threadId': thread, 'turnId': turn, 'item': value})
def delta(thread, turn, item_id, text):
    notify('item/agentMessage/delta', {'threadId': thread, 'turnId': turn, 'itemId': item_id, 'delta': text})
def completed(thread, turn, status='completed', error=None):
    notify('turn/completed', {'threadId': thread, 'turn': {'id': turn, 'items': [], 'status': status, 'error': error}})
def ask(thread, turn, rid, method, params):
    params = dict(params, threadId=thread, turnId=turn)
    OWNERS[json.dumps(rid)] = thread
    emit({'id': rid, 'method': method, 'params': params})
def command(item_id, text, status='inProgress', **extra):
    return dict({'type': 'commandExecution', 'id': item_id, 'command': text, 'cwd': '/invented/work', 'status': status,
                 'commandActions': [{'type': 'unknown', 'command': text}]}, **extra)

def hold(thread, turn):
    """Holds the turn until it is steered (then completes) or interrupted."""
    while True:
        message = yield
        method = message.get('method')
        if method == 'turn/steer':
            if message['params'].get('expectedTurnId') != turn:
                emit({'id': message['id'], 'error': {'code': -32600, 'message': 'expected turn mismatch'}})
                continue
            emit({'id': message['id'], 'result': {'turnId': turn}})
            words = message['params']['input'][0]['text']
            delta(thread, turn, 'msg-steered', 'steered: ' + words)
            completed(thread, turn)
            return
        if method == 'turn/interrupt':
            emit({'id': message['id'], 'result': {}})
            completed(thread, turn, 'interrupted')
            return

def turn_body(thread, turn, text, n):
    if 'crash' in text:
        sys.stderr.write('crashed on purpose\n')
        sys.stderr.flush()
        os._exit(3)
    if 'fail' in text:
        completed(thread, turn, 'failed', {'message': 'invented failure'})
        return
    if 'hold' in text:
        delta(thread, turn, 'msg-1', 'Holding.')
        if 'approval' in text:
            ask(thread, turn, 'approval-hold-%d' % n, 'item/commandExecution/requestApproval',
                {'itemId': 'cmd-hold', 'startedAtMs': 1, 'command': 'touch held', 'cwd': '/invented/work', 'reason': 'Hold it.'})
        yield from hold(thread, turn)
        return
    if 'early end' in text:
        ask(thread, turn, 'approval-early-%d' % n, 'item/commandExecution/requestApproval',
            {'itemId': 'cmd-early', 'startedAtMs': 1, 'command': 'touch early', 'cwd': '/invented/work'})
        completed(thread, turn)
        return
    if 'approve' in text:
        rid = 7 if 'number' in text else ('7' if 'string-seven' in text else 'approval-%d' % n)
        item('started', thread, turn, command('cmd-approve', 'touch approved'))
        ask(thread, turn, rid, 'item/commandExecution/requestApproval',
            {'itemId': 'cmd-approve', 'startedAtMs': 1, 'command': 'touch approved', 'cwd': '/invented/work', 'reason': 'Write a file.'})
        answer = yield
        decision = answer.get('result', {}).get('decision')
        item('completed', thread, turn, command('cmd-approve', 'touch approved', 'completed' if decision == 'accept' else 'declined',
                                                 aggregatedOutput='', exitCode=0 if decision == 'accept' else None))
        delta(thread, turn, 'msg-1', 'answered ' + str(decision))
        completed(thread, turn)
        return
    if 'file' in text:
        change = {'type': 'fileChange', 'id': 'edit-1', 'status': 'inProgress',
                  'changes': [{'path': '/invented/work/notes.md', 'kind': {'type': 'update', 'move_path': None}, 'diff': '+SECRET PATCH LINE'}]}
        item('started', thread, turn, change)
        ask(thread, turn, 'file-%d' % n, 'item/fileChange/requestApproval',
            {'itemId': 'edit-1', 'startedAtMs': 1, 'reason': 'Edit notes.', 'grantRoot': None})
        answer = yield
        item('completed', thread, turn, dict(change, status='completed'))
        delta(thread, turn, 'msg-1', 'answered ' + str(answer.get('result', {}).get('decision')))
        completed(thread, turn)
        return
    if 'permissions' in text:
        ask(thread, turn, 'permissions-%d' % n, 'item/permissions/requestApproval',
            {'itemId': 'perm-1', 'startedAtMs': 1, 'cwd': '/invented/work', 'reason': 'Reach the network.',
             'permissions': {'network': {'enabled': True}}})
        answer = yield
        delta(thread, turn, 'msg-1', 'granted ' + json.dumps(answer.get('result')))
        completed(thread, turn)
        return
    if 'question' in text:
        ask(thread, turn, 'question-%d' % n, 'item/tool/requestUserInput', {
            'itemId': 'ask-1', 'autoResolutionMs': 60000, 'questions': [
                {'id': 'color', 'header': 'Color', 'question': 'Which color?', 'isOther': True, 'isSecret': False,
                 'options': [{'label': 'Red', 'description': 'Warm.'}, {'label': 'Blue', 'description': 'Cool.'}]},
                {'id': 'name', 'header': 'Name', 'question': 'Your name?', 'isOther': False, 'isSecret': True, 'options': None}]})
        answer = yield
        delta(thread, turn, 'msg-1', 'answers ' + json.dumps(answer.get('result')))
        completed(thread, turn)
        return
    if 'unknown' in text:
        notify('invented/notification', {'threadId': thread, 'turnId': turn, 'secret': 'MUST-NOT-RETAIN'})
        notify('error', {'threadId': thread, 'turnId': turn, 'willRetry': True,
                         'error': {'message': 'MUST-NOT-RETAIN either'}})
        delta(thread, turn, 'msg-1', 'Known.')
        completed(thread, turn)
        return
    if 'compact' in text:
        compaction = {'type': 'contextCompaction', 'id': 'compact-1'}
        item('started', thread, turn, compaction)
        item('completed', thread, turn, compaction)
        completed(thread, turn)
        return
    if 'children' in text:
        child = thread + '-child'
        child_turn = 'turn-' + child
        CHILD_OF[child] = thread
        notify('thread/started', {'thread': {'id': child, 'parentThreadId': thread, 'agentNickname': 'helper',
                                             'agentRole': 'worker', 'source': {'subAgent': {'thread_spawn': {'parent_thread_id': thread, 'depth': 1}}}}})
        spawn = {'type': 'collabAgentToolCall', 'id': 'spawn-1', 'tool': 'spawnAgent', 'status': 'inProgress',
                 'senderThreadId': thread, 'receiverThreadIds': [child], 'prompt': 'Help out.', 'agentsStates': {child: {'status': 'running'}}}
        item('started', thread, turn, spawn)
        notify('turn/started', {'threadId': child, 'turn': {'id': child_turn, 'items': [], 'status': 'inProgress'}})
        item('started', child, child_turn, command('child-cmd', 'ls'))
        item('completed', child, child_turn, command('child-cmd', 'ls', 'completed', aggregatedOutput='a\n', exitCode=0))
        ask(child, child_turn, 'child-approval-%d' % n, 'item/commandExecution/requestApproval',
            {'itemId': 'child-cmd-2', 'startedAtMs': 1, 'command': 'touch child', 'cwd': '/invented/work', 'reason': 'Child writes.'})
        while True:
            answer = yield
            if answer.get('method') == 'turn/interrupt' and answer['params'].get('threadId') == thread:
                emit({'id': answer['id'], 'result': {}})
                completed(thread, turn, 'interrupted')
                # The adapter interrupts the sub-agent's turn too.
                while True:
                    message = yield
                    if message.get('method') == 'turn/interrupt' and message['params'].get('threadId') == child:
                        emit({'id': message['id'], 'result': {}})
                        completed(child, child_turn, 'interrupted')
                        return
            if 'result' in answer:
                break
        delta(thread, turn, 'msg-1', 'child answered ' + str(answer.get('result', {}).get('decision')))
        if 'linger' in text:
            item('completed', thread, turn, dict(spawn, status='completed', agentsStates={child: {'status': 'running'}}))
            completed(thread, turn)
            # The adapter interrupts the sub-agent's turn once the root's has ended.
            while True:
                message = yield
                if message.get('method') == 'turn/interrupt' and message['params'].get('threadId') == child:
                    emit({'id': message['id'], 'result': {}})
                    completed(child, child_turn, 'interrupted')
                    return
        completed(child, child_turn)
        item('completed', thread, turn, dict(spawn, status='completed', agentsStates={child: {'status': 'completed'}}))
        completed(thread, turn)
        return
    if 'stale' in text:
        # An earlier turn's late end, which ends nothing now.
        completed(thread, 'turn-0')
    delta(thread, turn, 'msg-1', 'Hel')
    delta(thread, turn, 'msg-1', 'lo.')
    item('completed', thread, turn, {'type': 'agentMessage', 'id': 'msg-1', 'text': 'Hello.'})
    item('started', thread, turn, command('cmd-1', 'ls'))
    item('completed', thread, turn, command('cmd-1', 'ls', 'completed', aggregatedOutput='notes.md\n', exitCode=0, durationMs=5))
    change = {'type': 'fileChange', 'id': 'edit-2', 'status': 'completed',
              'changes': [{'path': '/invented/work/new.md', 'kind': {'type': 'add'}, 'diff': '+hi'}]}
    item('started', thread, turn, dict(change, status='inProgress'))
    item('completed', thread, turn, change)
    completed(thread, turn)

def run(thread, value=None):
    generator = TURNS.get(thread)
    if generator is None:
        return
    try:
        generator.send(value)
    except StopIteration:
        TURNS.pop(thread, None)
        TURN_IDS.pop(thread, None)

def opened(message, thread):
    cwd = message['params'].get('cwd')
    return {'thread': {'id': thread, 'sessionId': 'session-' + thread, 'status': {'type': 'idle'}, 'turns': []},
            'model': 'stand-in-model', 'modelProvider': 'invented', 'cwd': cwd, 'approvalPolicy': 'on-request',
            'sandbox': {'type': 'workspaceWrite'}, 'reasoningEffort': None}

while True:
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    message = json.loads(line)
    log(message)
    method = message.get('method')
    if method is None:
        # An answer to one of its requests: the turn that asked goes on.
        thread = OWNERS.pop(json.dumps(message.get('id')), None)
        thread = CHILD_OF.get(thread, thread)
        if thread is not None:
            run(thread, message)
        continue
    if 'id' not in message:
        continue
    params = message.get('params') or {}
    if method == 'initialize':
        agent = (root / 'user-agent').read_text().strip() if (root / 'user-agent').exists() else 'codex-cli/0.162.1'
        emit({'id': message['id'], 'result': {'userAgent': agent, 'platformFamily': 'unix', 'platformOs': 'macos',
                                              'codexHome': '/invented/codex-home'}})
    elif method == 'thread/start':
        THREADS += 1
        emit({'id': message['id'], 'result': opened(message, 'thread-%d' % THREADS)})
    elif method == 'thread/resume':
        thread = params['threadId']
        if thread == 'missing-thread':
            emit({'id': message['id'], 'error': {'code': -32600, 'message': 'no rollout found for thread id missing-thread'}})
            continue
        if (root / 'resume.refuse').exists():
            (root / 'resume.refuse').unlink()
            emit({'id': message['id'], 'error': {'code': -32600, 'message': 'invented refusal'}})
            continue
        emit({'id': message['id'], 'result': opened(message, thread)})
    elif method == 'model/list':
        emit({'id': message['id'], 'result': {'data': [
            {'model': 'stand-in-model', 'displayName': 'Stand-in', 'hidden': False, 'isDefault': True,
             'defaultReasoningEffort': 'medium',
             'supportedReasoningEfforts': [{'reasoningEffort': e} for e in ['low', 'medium', 'high', 'xhigh', 'ultra']]}],
            'nextCursor': None}})
    elif method == 'config/read':
        effort = (root / 'effort').read_text().strip() if (root / 'effort').exists() else None
        emit({'id': message['id'], 'result': {'config': {'model_reasoning_effort': effort}}})
    elif method == 'turn/start':
        thread = params['threadId']
        COUNT += 1
        turn = 'turn-%d' % COUNT
        text = params['input'][0]['text']
        if 'late' in text:
            (root / 'late.ready').write_text('')
            while not (root / 'late.release').exists():
                time.sleep(0.005)
        notify('turn/started', {'threadId': thread, 'turn': {'id': turn, 'items': [], 'status': 'inProgress'}})
        emit({'id': message['id'], 'result': {'turn': {'id': turn, 'items': [], 'status': 'inProgress'}}})
        TURNS[thread] = turn_body(thread, turn, text, COUNT)
        TURN_IDS[thread] = turn
        run(thread)
    elif method in ('turn/steer', 'turn/interrupt'):
        thread = CHILD_OF.get(params.get('threadId'), params.get('threadId'))
        if thread in TURNS:
            run(thread, message)
        elif method == 'turn/interrupt':
            emit({'id': message['id'], 'result': {}})
        else:
            emit({'id': message['id'], 'error': {'code': -32600, 'message': 'no active turn to steer'}})
    else:
        emit({'id': message['id'], 'error': {'code': -32601, 'message': 'unknown method ' + method}})
