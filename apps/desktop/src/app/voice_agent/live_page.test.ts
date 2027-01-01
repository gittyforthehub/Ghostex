// The page of a GPT-Live call (live_page.html) against a made-up microphone, picker and connection.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeEach, expect, test, vi } from 'vitest';

const html = readFileSync(fileURLToPath(new URL('./live_page.html', import.meta.url)), 'utf8');
const script = html.split('<script>')[1].split('</script>')[0];

class Track {
  enabled = true;
  live = true;
  onended?: () => void;
  stop() {
    this.live = false;
  }
}

const streamOf = (track: Track) => ({
  getAudioTracks: () => [track],
  getVideoTracks: () => [track],
});
const refusal = (name: string, message: string) => Object.assign(new Error(message), { name });
const settle = () => new Promise((done) => setTimeout(done, 0));

let said: any[];
let microphone: Track;
let senders: Record<string, { track: Track | null; replaceTrack(track: Track | null): Promise<void> }>;
let peer: any;
let elements: Record<string, any>;
let getDisplayMedia: ReturnType<typeof vi.fn>;
let getUserMedia: ReturnType<typeof vi.fn>;
let tell: (command: object) => void;

function openPage() {
  const page: any = {};
  new Function('window', 'document', 'navigator', 'webkit', 'RTCPeerConnection', 'MediaStream', script)(
    page,
    { getElementById: (id: string) => elements[id] },
    { mediaDevices: { getUserMedia, getDisplayMedia } },
    { messageHandlers: { voicePage: { postMessage: (text: string) => said.push(JSON.parse(text)) } } },
    class {
      iceGatheringState = 'complete';
      connectionState = 'new';
      localDescription: any;
      setRemoteDescription = vi.fn(async () => {});
      constructor() {
        peer = this;
      }
      addTransceiver(kind: string) {
        const sender = {
          track: null as Track | null,
          async replaceTrack(track: Track | null) {
            sender.track = track;
          },
        };
        senders[kind] = sender;
        return { sender };
      }
      createDataChannel() {}
      async createOffer() {
        return { type: 'offer', sdp: `offer with ${Object.keys(senders)}` };
      }
      async setLocalDescription(offer: any) {
        this.localDescription = offer;
      }
    },
    class {
      constructor(readonly tracks: Track[]) {}
    },
  );
  tell = page.tell;
}

beforeEach(async () => {
  said = [];
  senders = {};
  elements = { voice: {}, view: { srcObject: null } };
  microphone = new Track();
  getUserMedia = vi.fn(async () => streamOf(microphone));
  getDisplayMedia = vi.fn();
  openPage();
  await settle();
});

async function share(track = new Track()) {
  getDisplayMedia.mockResolvedValueOnce(streamOf(track));
  tell({ type: 'share' });
  await settle();
  return track;
}

test('offers sound and video without touching the screen', () => {
  expect(said).toEqual([{ type: 'offer', sdp: 'offer with audio,video' }]);
  expect(getDisplayMedia).not.toHaveBeenCalled();
  expect(senders.video.track).toBeNull();
  tell({ type: 'answer', sdp: 'theirs' });
  expect(peer.setRemoteDescription).toHaveBeenCalledWith({ type: 'answer', sdp: 'theirs' });
});

test('the microphone stays shut until the app opens it', () => {
  expect(microphone.enabled).toBe(false);
  tell({ type: 'sound', microphone: true, voice: false });
  expect(microphone.enabled).toBe(true);
  expect(elements.voice.muted).toBe(true);
  tell({ type: 'sound', microphone: false, voice: true });
  expect(microphone.enabled).toBe(false);
  expect(elements.voice.muted).toBe(false);
});

test('sharing sends the pick, without sound, and stopping ends the capture', async () => {
  const track = await share();
  expect(getDisplayMedia).toHaveBeenCalledWith({ video: true, audio: false });
  expect(senders.video.track).toBe(track);
  expect(elements.view.srcObject.tracks).toEqual([track]);
  expect(said.at(-1)).toEqual({ type: 'share', on: true });

  tell({ type: 'stopSharing' });
  expect(track.live).toBe(false);
  expect(senders.video.track).toBeNull();
  expect(elements.view.srcObject).toBeNull();
  expect(said.at(-1)).toEqual({ type: 'share', on: false, ended: false });
  expect(senders.audio.track).toBe(microphone);
  expect(microphone.live).toBe(true);

  const next = await share();
  expect(senders.video.track).toBe(next);
  expect(said.at(-1)).toEqual({ type: 'share', on: true });
});

test('closing the picker shares nothing and is no error', async () => {
  getDisplayMedia.mockRejectedValueOnce(refusal('NotAllowedError', 'denied'));
  tell({ type: 'share' });
  await settle();
  expect(said.at(-1)).toEqual({ type: 'share', on: false });
  expect(senders.video.track).toBeNull();

  getDisplayMedia.mockRejectedValueOnce(refusal('NotReadableError', 'no capture'));
  tell({ type: 'share' });
  await settle();
  expect(said.at(-1)).toEqual({ type: 'share', on: false, message: 'no capture' });
});

test('a capture that fails to attach does not stay on', async () => {
  senders.video.replaceTrack = async () => {
    throw new Error('wrong codec');
  };
  const track = await share();
  expect(track.live).toBe(false);
  expect(said.at(-1)).toEqual({ type: 'share', on: false, message: 'wrong codec' });
});

test('the system ending the capture ends the share', async () => {
  const track = await share();
  track.onended?.();
  expect(senders.video.track).toBeNull();
  expect(said.at(-1)).toEqual({ type: 'share', on: false, ended: true });
});

test('says why a call cannot go on', async () => {
  peer.connectionState = 'failed';
  peer.onconnectionstatechange();
  expect(said.at(-1)).toEqual({ type: 'failed', message: 'The connection to OpenAI was lost.' });

  said = [];
  getUserMedia.mockRejectedValueOnce(refusal('NotAllowedError', 'no microphone'));
  openPage();
  await settle();
  expect(said).toEqual([
    { type: 'failed', microphone: true, denied: true, message: 'no microphone' },
  ]);
});
