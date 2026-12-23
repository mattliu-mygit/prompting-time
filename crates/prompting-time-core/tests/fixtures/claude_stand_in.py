#!/usr/bin/env python3
# A stand-in `claude` that Prompting Time's Claude chats on eevee's Session run: Claude's stdio
# protocol, invented data only. A test appends the turn's body, which runs once the prompt is read.
# Files beside the script steer it: `version`, `signed-out`, `thinking-metadata`, `missing-resume`,
# `hold-initialize`, `hold-prompt`.
import json, os, pathlib, sys, time
root = pathlib.Path(__file__).parent
def emit(value):
    print(json.dumps(value), flush=True)
def receive():
    return json.loads(sys.stdin.readline())
def record(name, value):
    (root / name).write_text(json.dumps(value))
def append(name, value):
    with open(root / name, 'a') as file:
        file.write(json.dumps(value) + '\n')
def barrier(name):
    record(name + '.ready', True)
    while not (root / (name + '.release')).exists():
        time.sleep(0.005)
def result(**extra):
    fields = dict(type='result', session_id=session, subtype='success', is_error=False)
    fields.update(extra)
    emit(fields)
def assistant(content, parent=None, mid='message-1'):
    emit(dict(type='assistant', session_id=session, parent_tool_use_id=parent,
              message=dict(id=mid, content=content)))
def tool_result(tool, parent=None, is_error=False, content='done'):
    emit(dict(type='user', session_id=session, parent_tool_use_id=parent,
              message=dict(role='user', content=[dict(type='tool_result', tool_use_id=tool,
                                                      is_error=is_error, content=content)])))
def task(kind, tid, tool, **extra):
    emit(dict(type='system', subtype=kind, session_id=session, task_id=tid, tool_use_id=tool, **extra))
def system(subtype, **extra):
    emit(dict(type='system', subtype=subtype, session_id=session, **extra))
def permission(rid='request-1', tool='Write', data=None):
    emit(dict(type='control_request', request_id=rid, request=dict(subtype='can_use_tool',
         tool_name=tool, tool_use_id='tool-' + rid, input=data or {'file_path':'invented.txt','content':'INVENTED'})))
def answer_to(rid):
    while True:
        message = receive()
        if message.get('type') == 'control_response' and message['response'].get('request_id') == rid:
            return message['response']
def wait_for_interrupt():
    while True:
        message = receive()
        if message.get('type') == 'control_request' and message['request'].get('subtype') == 'interrupt':
            emit({'type':'control_response','response':{'subtype':'success','request_id':message['request_id']}})
            result(subtype='error_during_execution', is_error=True, terminal_reason='aborted_streaming', result='')
            return
if '--version' in sys.argv:
    print((root / 'version').read_text() if (root / 'version').exists() else '2.1.314 (Claude Code)')
    sys.exit(0)
if 'auth' in sys.argv:
    emit({'loggedIn':not (root / 'signed-out').exists(),'account':'MUST-NOT-RETAIN'})
    sys.exit(0)
session = next(arg.split('=',1)[1] for arg in sys.argv if arg.startswith(('--session-id=', '--resume=')))
record('args', sys.argv[1:])
record('env', {key: os.environ.get(key) for key in ['INVENTED_VARIABLE', 'CLAUDECODE', 'CLAUDE_CODE_ENTRYPOINT']})
append('argvs', sys.argv[1:])
if (root / 'missing-resume').exists() and any(arg.startswith('--resume=') for arg in sys.argv):
    print('No conversation found with session ID: invented', file=sys.stderr, flush=True)
    sys.exit(1)
record('pid', os.getpid())
initialize = receive()
if (root / 'hold-initialize').exists():
    barrier('initialize')
models = [{'value':'default','resolvedModel':'invented-model','supportsEffort':True,'supportedEffortLevels':['low','medium','high','xhigh','max']}]
metadata = json.loads((root / 'thinking-metadata').read_text()) if (root / 'thinking-metadata').exists() else {}
emit({'type':'control_response','response':{'subtype':'success','request_id':initialize['request_id'],'response':{'models':metadata.get('models', models), 'account':'MUST-NOT-RETAIN'}}})
message = receive()
if message.get('request', {}).get('subtype') == 'get_settings':
    applied = {'model':'invented-model','effort':os.environ.get('CLAUDE_CODE_EFFORT_LEVEL', 'high')}
    settings = json.loads(sys.argv[sys.argv.index('--settings')+1]) if '--settings' in sys.argv else {}
    record('compaction-env', {key:os.environ.get(key) for key in ['DISABLE_COMPACT','DISABLE_AUTO_COMPACT','CLAUDE_CODE_AUTO_COMPACT_WINDOW']})
    emit({'type':'control_response','response':{'subtype':'success','request_id':message['request_id'],'response':{'applied':metadata.get('applied', applied), 'effective':metadata.get('effective', settings), 'errors':metadata.get('errors', []), 'settings':{'secret':'MUST-NOT-RETAIN'}}}})
    prompt = receive()
else:
    prompt = message
record('prompt', prompt)
append('prompts', prompt['message']['content'])
record('effort-env', os.environ.get('CLAUDE_CODE_EFFORT_LEVEL'))
if (root / 'hold-prompt').exists():
    barrier('prompt')
