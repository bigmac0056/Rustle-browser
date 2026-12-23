// Provide feedback even when WebKit rejects before calling the native delegate.
// No permission is stored here, no data leaves the Web API's original callbacks.
(() => {
  if (!window.isSecureContext || window.top !== window) return;
  const say = window.alert.bind(window);
  const ask = window.confirm.bind(window);
  const host = location.host;
  const denied = kind => say(host + ' · Доступ не предоставлен. Проверьте разрешение сайта и Системные настройки → Конфиденциальность и безопасность → ' + kind + ' → Rustle. После изменения обновите страницу.');
  const geo = navigator.geolocation;
  if (geo) for (const method of ['getCurrentPosition','watchPosition']) {
    const original = geo[method];
    if (typeof original !== 'function') continue;
    geo[method] = function(success, failure, options) {
      if (this !== geo || typeof success !== 'function') return original.apply(this,arguments);
      if (!ask('Разрешить сайту ' + host + ' запросить геопозицию?')) {
        if (typeof failure === 'function') queueMicrotask(()=>failure({code:1,PERMISSION_DENIED:1,message:'Permission denied'}));
        return method === 'watchPosition' ? 0 : undefined;
      }
      return original.call(this,success,error=>{
        if (error.code===1) denied('Службы геолокации');
        if (typeof failure==='function') failure(error);
      },options);
    };
  }
  const media = navigator.mediaDevices;
  if (media?.getUserMedia) {
    const capture=media.getUserMedia;
    media.getUserMedia=function(constraints){
      return capture.apply(this,arguments).catch(error=>{
        if (error.name==='NotAllowedError') denied(constraints?.video?'Камера':'Микрофон');
        throw error;
      });
    };
  }
  if (typeof window.Notification?.requestPermission==='function') {
    const original=Notification.requestPermission;
    Notification.requestPermission=function(){
      const result=original.apply(this,arguments);
      result?.then?.(state=>{
        if (state==='denied') say(host+' · Веб-уведомления недоступны в этой версии Rustle.');
      },()=>{});
      return result;
    };
  }
})();
