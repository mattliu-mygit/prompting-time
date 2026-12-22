#!/usr/bin/env python3
# A stand-in `devin` that Prompting Time's Devin chats on eevee's Session run: `devin acp`'s ACP
# over stdio, invented data only. It answers requests until the prompt; a test appends the turn's
# body, which runs once the prompt is read, with `prompt` set. Files beside the script steer it:
# `version`, `auth`, `missing` (a session/load Devin doesn't have), `hold-load` and `hold-prompt`
# (barriers: `<name>.ready`, then wait for `<name>.release`), and `offered` (the models its `model`
# config option offers, one per line, which session/set_config_option switches between).
import json, os, pathlib, sys, time
root = pathlib.Path(__file__).parent
SESSION = 'invented-session'
def emit(value):
    print(json.dumps(value), flush=True)
def receive():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    return json.loads(line)
def record(name, value):
    (root / name).write_text(json.dumps(value))
def append(name, value):
    with open(root / name, 'a') as file:
        file.write(json.dumps(value) + '\n')
def barrier(name):
    record(name + '.ready', True)
    while not (root / (name + '.release')).exists():
        time.sleep(0.005)
def update(session_update, **fields):
    emit({'jsonrpc':'2.0','method':'session/update','params':{'sessionId':SESSION,'update':dict(sessionUpdate=session_update, **fields)}})
def text(value):
    update('agent_message_chunk', content={'type':'text','text':value})
def stop(reason='end_turn'):
    emit({'jsonrpc':'2.0','id':prompt['id'],'result':{'stopReason':reason}})
def permission(rid='permission-1', tool='tool-1'):
    emit({'jsonrpc':'2.0','id':rid,'method':'session/request_permission','params':{'sessionId':SESSION,
        'toolCall':{'toolCallId':tool,'_meta':{'cognition.ai/editableCommand':'touch invented','cognition.ai/permissionRule':'Exec(touch)'}},
        'options':[{'optionId':'allow_once','kind':'allow_once'},{'optionId':'allow_always','kind':'allow_always'},{'optionId':'reject_once','kind':'reject_once'}]}})
def answer(request, result):
    emit({'jsonrpc':'2.0','id':request['id'],'result':result})
if '--version' in sys.argv:
    print((root / 'version').read_text() if (root / 'version').exists() else 'devin 3000.11.234 (invented)')
    sys.exit(0)
# Like Devin started from Devin Desktop's terminals, which set ACP_BACKEND: no login.
if 'auth' in sys.argv:
    signed_in = 'Not logged in' if 'ACP_BACKEND' in os.environ else 'Logged in (via Devin).'
    print((root / 'auth').read_text() if (root / 'auth').exists() else signed_in)
    sys.exit(0)
if 'ACP_BACKEND' in os.environ:
    sys.exit(1)
append('argvs', sys.argv[1:])
record('env', {key: os.environ.get(key) for key in ['INVENTED_VARIABLE', 'DEVIN_MODEL', 'ACP_BACKEND']})
record('pid', os.getpid())
modes = {'currentModeId':'accept-edits','availableModes':[{'id':'accept-edits','name':'Code'},{'id':'smart','name':'Smart'}]}
config = [{'id':'model','currentValue':'invented-model'},{'id':'thought_level','currentValue':'high'}]
if (root / 'offered').exists():
    config[0]['options'] = [{'value':value} for value in (root / 'offered').read_text().split()]
while True:
    request = receive()
    method = request.get('method')
    if 'id' not in request:
        continue
    if method == 'initialize':
        emit({'jsonrpc':'2.0','method':'_cognition.ai/output','params':{'message':'MUST-NOT-RETAIN'}})
        answer(request, {'protocolVersion':1,'agentCapabilities':{'loadSession':True}})
    elif method == 'session/new':
        record('new', request['params'])
        append('news', request['params'])
        answer(request, {'sessionId':SESSION,'modes':modes,'configOptions':config})
    elif method == 'session/load':
        record('load', request['params'])
        append('loads', request['params']['sessionId'])
        if (root / 'hold-load').exists():
            barrier('load')
        if (root / 'missing').exists():
            emit({'jsonrpc':'2.0','id':request['id'],'error':{'code':-32002,'message':'session not found'}})
            continue
        update('user_message_chunk', content={'type':'text','text':'REPLAYED-USER'})
        text('REPLAYED-ANSWER')
        answer(request, {'modes':modes,'configOptions':config})
    elif method == 'session/set_config_option':
        record('config', request['params'])
        offered = [option['value'] for option in config[0].get('options', [])]
        if request['params']['value'] not in offered:
            emit({'jsonrpc':'2.0','id':request['id'],'error':{'code':-32602,'message':'Invalid params'}})
            continue
        config[0]['currentValue'] = request['params']['value']
        answer(request, {'configOptions':config})
    elif method == 'session/prompt':
        prompt = request
        record('prompt', request['params'])
        append('prompts', request['params']['prompt'][0]['text'])
        break
    else:
        emit({'jsonrpc':'2.0','id':request['id'],'error':{'code':-32601,'message':'Method not found'}})
if (root / 'hold-prompt').exists():
    barrier('prompt')
