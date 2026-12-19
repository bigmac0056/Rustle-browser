// Served only on the isolated loopback fixture. No device access. Test decoded
// video pixels and PCM before a zero-gain node on the VM's null sink.
document.addEventListener('keydown', async e => {
  if (!e.isTrusted || e.key !== 'F9') return;
  const report = name => fetch('/proof/' + name, {method:'POST', body:''});
  const video = document.querySelector('video');
  const mse = new MediaSource();
  const ctx = new AudioContext();
  const analyser = ctx.createAnalyser();
  const gain = ctx.createGain();
  gain.gain.value = 0;
  ctx.createMediaElementSource(video).connect(analyser).connect(gain).connect(ctx.destination);
  const samples = new Float32Array(analyser.fftSize);
  const canvas = document.createElement('canvas');
  canvas.width = 160;
  canvas.height = 90;
  const draw = canvas.getContext('2d');
  let audio = false, frames = false;
  const timer = setInterval(() => {
    if (!audio) {
      analyser.getFloatTimeDomainData(samples);
      if (samples.some(v => Math.abs(v) > 0.001)) {
        audio = true;
        report('pcm');
      }
    }
    if (!frames && video.currentTime > 0.25 && video.videoWidth === 160) {
      draw.drawImage(video, 0, 0);
      const pixel = draw.getImageData(80,45,1,1).data;
      if (pixel[0] > 180 && pixel[1] < 60 && pixel[2] < 60) {
        frames = true;
        report('avc');
      }
    }
    if (audio && frames) clearInterval(timer);
  }, 50);
  video.addEventListener('error', () => report('mediaError'));
  video.muted = false;
  mse.addEventListener('sourceopen', async () => {
    try {
      const buf = mse.addSourceBuffer('video/mp4; codecs="avc1.42c01e, mp4a.40.2"');
      buf.addEventListener('updateend', () => mse.endOfStream(), {once:true});
      buf.appendBuffer(await (await fetch('/qa.mp4')).arrayBuffer());
      report('mse');
    } catch { report('mediaError'); }
  }, {once:true});
  video.src = URL.createObjectURL(mse);
  ctx.resume();
  video.play().catch(() => report('mediaError'));
});
