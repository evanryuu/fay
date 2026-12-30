import { contextBridge, ipcRenderer, webUtils, type IpcRendererEvent } from 'electron';
import type { Command, FayApi, FayEvent } from '../shared/types';

type Reply<T> = { ok: true; value: T } | { ok: false; error: string };

async function call<T>(channel: string, ...args: unknown[]): Promise<T> {
  const reply = (await ipcRenderer.invoke(channel, ...args)) as Reply<T>;
  if (!reply.ok) throw new Error(reply.error);
  return reply.value;
}

function listen<A extends unknown[]>(channel: string, listener: (...args: A) => void) {
  const wrapped = (_event: IpcRendererEvent, ...args: unknown[]) => listener(...(args as A));
  ipcRenderer.on(channel, wrapped);
  return () => {
    ipcRenderer.off(channel, wrapped);
  };
}

const api: FayApi = {
  snapshot: () => call('snapshot'),
  onEvent: (listener) => listen<[FayEvent]>('fay:event', listener),
  onOutput: (listener) => listen<[string, Uint8Array]>('fay:output', listener),
  onCommand: (listener) => listen<[Command]>('fay:command', listener),
  attach: (id) => call('attach', id),
  write: (id, data, binary) => ipcRenderer.send('write', id, data, binary === true),
  resize: (id, cols, rows) => ipcRenderer.send('resize', id, cols, rows),
  wheel: (key, lines, row, col, shift, alt, control) => ipcRenderer.send('wheel', key, lines, row, col, shift, alt, control),
  click: (key, row, col) => ipcRenderer.send('click', key, row, col),
  setPalette: (fg, bg, ansi) => ipcRenderer.send('setPalette', fg, bg, ansi),
  openConversation: (id, resume) => ipcRenderer.send('openConversation', id, resume),
  resume: (id) => ipcRenderer.send('resume', id),
  setPending: (id, pending) => ipcRenderer.send('setPending', id, pending),
  rename: (id, title) => ipcRenderer.send('rename', id, title),
  archiveConfirmation: (id, closure) => call('archiveConfirmation', id, closure),
  archive: (id, closure) => call('archive', id, closure),
  unarchive: (id) => call('unarchive', id),
  create: (draft, variant) => call('create', draft, variant ?? null),
  checkDraft: (draft) => call('checkDraft', draft),
  startInDirectory: (directory, agent, executable) => call('startInDirectory', directory, agent, executable),
  discover: (agent) => call('discover', agent),
  transcript: (id) => call('transcript', id),
  mergeRequests: (id) => call('mergeRequests', id),
  reviews: () => call('reviews'),
  setReviewSites: (gitlab, github) => call('setReviewSites', gitlab, github),
  reviewDetail: (url, mine) => call('reviewDetail', url, mine),
  mergeReview: (url, sha, method) => call('mergeReview', url, sha, method),
  reviewOwners: () => call('reviewOwners'),
  preview: (id) => call('preview', id),
  search: (query) => call('search', query),
  importHistory: () => call('importHistory'),
  refreshSearchIndex: () => call('refreshSearchIndex'),
  switchDaemon: () => call('switchDaemon'),
  hideBanner: () => ipcRenderer.send('hideBanner'),
  selectConversation: (id) => ipcRenderer.send('selectConversation', id),
  setPinned: (id, pinned) => ipcRenderer.send('setPinned', id, pinned),
  movePin: (id, to) => ipcRenderer.send('movePin', id, to),
  addProject: (directory) => call('addProject', directory),
  removeProject: (path) => call('removeProject', path),
  renameProject: (path, name) => call('renameProject', path, name),
  archiveProject: (path, archived) => call('archiveProject', path, archived),
  setProjectInstructions: (path, text) => call('setProjectInstructions', path, text),
  addProjectFiles: (path, files) => call('addProjectFiles', path, files),
  addProjectText: (path, title, text) => call('addProjectText', path, title, text),
  removeProjectFile: (path, file) => call('removeProjectFile', path, file),
  rememberProject: (path, text, replaces) => call('rememberProject', path, text, replaces),
  forgetProject: (path, id) => call('forgetProject', path, id),
  moveToProject: (id, path) => call('moveToProject', id, path),
  quitConfirmation: (stopAgents) => call('quitConfirmation', stopAgents),
  finishQuit: (stopAgents) => ipcRenderer.send('finishQuit', stopAgents),
  chat: (id, command) => call('chat', id, command),
  chatHistory: (id) => call('chatHistory', id),
  chatShell: (id, shell) => call('chatShell', id, shell),
  chatAgent: (id, toolUse) => call('chatAgent', id, toolUse),
  switchView: (id, chat) => call('switchView', id, chat),
  chatView: () => call('chatView'),
  setChatView: (chat) => call('setChatView', chat),
  appearance: () => call('appearance'),
  setAppearance: (value) => call('setAppearance', value),
  pickDirectory: (title) => call('pickDirectory', title),
  pickPaths: (title) => call('pickPaths', title),
  revealPath: (path) => ipcRenderer.send('revealPath', path),
  openExternal: (url) => ipcRenderer.send('openExternal', url),
  pathForFile: (file) => webUtils.getPathForFile(file),
  openShell: (id) => call('openShell', id),
  files: (id) => call('files', id),
  searchFiles: (id, query) => call('searchFiles', id, query),
  changes: (id) => call('changes', id),
  fileDiff: (id, base, path, oldPath, untracked) => call('fileDiff', id, base, path, oldPath, untracked),
  openFile: (id, relative) => call('openFile', id, relative),
  saveFile: (id, text) => call('saveFile', id, text),
  voiceAuthorize: () => call('voiceAuthorize'),
  voiceStart: (id) => call('voiceStart', id),
  voiceFinish: () => ipcRenderer.send('voiceFinish'),
  voiceCancel: () => ipcRenderer.send('voiceCancel'),
  externalConfirmation: () => call('externalConfirmation'),
  toggleExternal: () => call('toggleExternal'),
  channels: () => call('channels'),
  slackFollow: (id) => call('slackFollow', id),
  stopSlackFollow: (id, channel, postedTs) => call('stopSlackFollow', id, channel, postedTs),
  setOverseer: (id, goal, acceptance) => call('setOverseer', id, goal, acceptance),
  pauseOverseer: (id, paused) => call('pauseOverseer', id, paused),
  checkOverseer: () => call('checkOverseer'),
  setOverseerExcluded: (id, excluded) => call('setOverseerExcluded', id, excluded),
  todos: () => call('todos'),
  openTodos: () => ipcRenderer.send('openTodos'),
  refreshTodos: () => ipcRenderer.send('refreshTodos'),
  setTrackerSite: (typed) => call('setTrackerSite', typed),
  setSlackWatch: (enable) => call('setSlackWatch', enable),
  finishSlackTodo: (key) => call('finishSlackTodo', key),
  startFromTodo: (key) => call('startFromTodo', key),
  holdTodo: (key) => ipcRenderer.send('holdTodo', key),
  releaseTodo: (slack, all) => ipcRenderer.send('releaseTodo', slack, all),
  createWorkItem: (id, title, description, template) => call('createWorkItem', id, title, description, template),
  linkWorkItem: (id, url) => call('linkWorkItem', id, url),
  unlinkWorkItem: (id, key) => call('unlinkWorkItem', id, key),
};

contextBridge.exposeInMainWorld('fay', api);
