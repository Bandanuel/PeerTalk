package org.peertalk;
import android.app.*;
import android.content.*;
import android.content.pm.ServiceInfo;
import android.graphics.PixelFormat;
import android.hardware.display.*;
import android.media.*;
import android.media.projection.*;
import android.os.*;
import android.widget.Toast;
import java.nio.ByteBuffer;
import org.json.JSONObject;

public final class CallService extends Service {
    AudioManager audio;
    AudioFocusRequest focus;
    MediaProjection projection;
    ImageReader reader;
    VirtualDisplay display;
    HandlerThread frames;
    volatile AudioRecord playback;
    volatile boolean ending;
    long lastFrame;
    @Override public IBinder onBind(Intent i){return null;}
    void foreground(boolean sharing){
        Intent stop=new Intent(this,CallService.class).setAction("end");
        Notification note=new Notification.Builder(this,"talk").setContentTitle("PeerTalk")
            .setContentText(sharing?"Передаётся экран и идёт разговор":"Идёт голосовой разговор")
            .setContentIntent(App.open(this)).setSmallIcon(R.drawable.icon).setOngoing(true)
            .addAction(new Notification.Action.Builder(null,"Завершить",PendingIntent.getService(this,1,stop,PendingIntent.FLAG_IMMUTABLE)).build())
            .build();
        if(Build.VERSION.SDK_INT>=30)startForeground(4,note,ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE|
            (sharing?ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION:0));
        else if(Build.VERSION.SDK_INT==29)startForeground(4,note,sharing?ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION:0);
        else startForeground(4,note);
    }
    final Runnable check=new Runnable(){
        public void run(){
            if(ending)return;
            App.worker.execute(()->{
                JSONObject s=App.run("service");
                App.ui.post(()->{
                    if(ending)return;
                    if(s.optInt("stage")==0){finishCall();return;}
                    if(!s.optBoolean("sharing")&&projection!=null)stopShare();
                    App.ui.postDelayed(this,1200);
                });
            });
        }
    };
    @Override public int onStartCommand(Intent i,int flags,int startId){
        String cmd=i==null?"end":i.getAction();
        if("end".equals(cmd)){finishCall();return START_NOT_STICKY;}
        if("stopCapture".equals(cmd)){stopShare();return START_NOT_STICKY;}
        if("capture".equals(cmd)){
            if(audio==null){stopSelf();return START_NOT_STICKY;}
            try{foreground(true);capture(i);}
            catch(Exception ex){stopShare();toast("Система не разрешила показ");}
            return START_NOT_STICKY;
        }
        if(audio!=null)return START_NOT_STICKY;
        try{
            foreground(false);
            audio=getSystemService(AudioManager.class);
            focus=new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
              .setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
              .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build())
              .setOnAudioFocusChangeListener(n->{
                  if(n==AudioManager.AUDIOFOCUS_LOSS)finishCall();
                  else if(n<0){App.run("mute","on",true);toast("Микрофон выключен при смене аудиофокуса");}
              }).build();
            if(audio.requestAudioFocus(focus)!=AudioManager.AUDIOFOCUS_REQUEST_GRANTED)throw new IllegalStateException();
            audio.setMode(AudioManager.MODE_IN_COMMUNICATION);
            JSONObject result=App.run(cmd,"id",i.getStringExtra("id"));
            if(result.has("error")){toast(result.optString("error"));finishCall();}
            else App.ui.postDelayed(check,1200);
        }catch(Exception ex){toast("Нужны разрешение микрофона и аудиофокус");finishCall();}
        return START_NOT_STICKY;
    }
    void toast(String text){Toast.makeText(this,text,Toast.LENGTH_LONG).show();}
    void capture(Intent i){
        Intent data=i.getParcelableExtra("token");
        projection=getSystemService(MediaProjectionManager.class).getMediaProjection(Activity.RESULT_OK,data);
        projection.registerCallback(new MediaProjection.Callback(){
            @Override public void onStop(){if(projection!=null)stopShare();}
        },App.ui);
        android.util.DisplayMetrics m=getResources().getDisplayMetrics();
        double scale=Math.min(960.0/m.widthPixels,720.0/m.heightPixels);
        int w=Math.max(2,((int)(m.widthPixels*scale))&~1), h=Math.max(2,((int)(m.heightPixels*scale))&~1);
        reader=ImageReader.newInstance(w,h,PixelFormat.RGBA_8888,2);
        frames=new HandlerThread("Projection");frames.start();
        reader.setOnImageAvailableListener(r->{
            try(Image image=r.acquireLatestImage()){
                if(image==null||SystemClock.elapsedRealtime()-lastFrame<80)return;
                lastFrame=SystemClock.elapsedRealtime();
                Image.Plane p=image.getPlanes()[0];
                if(p.getPixelStride()!=4)return;
                ByteBuffer b=p.getBuffer();byte[] raw=new byte[b.remaining()];b.get(raw);
                App.pixels(raw,w,h,p.getRowStride());
            }catch(IllegalStateException ignored){}
        },new Handler(frames.getLooper()));
        display=projection.createVirtualDisplay("PeerTalk",w,h,m.densityDpi,DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
            reader.getSurface(),null,null);
        boolean sound=false;
        if(i.getBooleanExtra("sound",false)&&Build.VERSION.SDK_INT>=29){
            try{playback();sound=true;}catch(Exception e){toast("Захват звука приложений недоступен");}
        }
        if(App.run("capture","sound",sound).has("error"))stopShare();
    }
    void playback(){
        AudioPlaybackCaptureConfiguration conf=new AudioPlaybackCaptureConfiguration.Builder(projection)
            .addMatchingUsage(AudioAttributes.USAGE_MEDIA).addMatchingUsage(AudioAttributes.USAGE_GAME).build();
        AudioRecord rec=new AudioRecord.Builder().setAudioPlaybackCaptureConfig(conf)
            .setAudioFormat(new AudioFormat.Builder().setSampleRate(48000).setEncoding(AudioFormat.ENCODING_PCM_16BIT)
            .setChannelMask(AudioFormat.CHANNEL_IN_MONO).build()).setBufferSizeInBytes(Math.max(9600,
            AudioRecord.getMinBufferSize(48000,AudioFormat.CHANNEL_IN_MONO,AudioFormat.ENCODING_PCM_16BIT))).build();
        try{rec.startRecording();}catch(Exception e){rec.release();throw e;}
        playback=rec;
        new Thread(()->{
            short[] block=new short[960];
            try{while(playback==rec){
                int n=rec.read(block,0,block.length,AudioRecord.READ_BLOCKING);
                if(n<=0)break;
                if(n==960)App.pcm(block);
            }}finally{rec.release();}
        },"AppSound").start();
    }
    void stopShare(){
        App.run("stopCapture");
        AudioRecord old=playback;playback=null;
        if(old!=null)try{old.stop();}catch(Exception ignored){}
        if(display!=null){display.release();display=null;}
        if(reader!=null){reader.close();reader=null;}
        if(frames!=null){frames.quitSafely();frames=null;}
        MediaProjection p=projection;projection=null;if(p!=null)p.stop();
        if(!ending&&audio!=null)foreground(false);
    }
    void finishCall(){
        if(ending)return;
        ending=true;App.ui.removeCallbacks(check);
        App.run("end");stopShare();
        if(audio!=null){
            try{
                if(Build.VERSION.SDK_INT>=31)audio.clearCommunicationDevice();
                else{audio.stopBluetoothSco();audio.setBluetoothScoOn(false);audio.setSpeakerphoneOn(false);}
            }catch(SecurityException ignored){}
            audio.setMode(AudioManager.MODE_NORMAL);
            if(focus!=null)audio.abandonAudioFocusRequest(focus);
        }
        stopForeground(STOP_FOREGROUND_REMOVE);stopSelf();
    }
    @Override public void onDestroy(){finishCall();super.onDestroy();}
}