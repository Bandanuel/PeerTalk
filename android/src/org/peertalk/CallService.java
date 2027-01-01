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
    String ticket="";
    int generation;
    static int nextAction;
    int stopAction;
    @Override public IBinder onBind(Intent i){return null;}
    void foreground(boolean sharing){
        Intent stop=new Intent(this,CallService.class).setAction("end").putExtra("ticket",ticket);
        Notification note=new Notification.Builder(this,"talk").setContentTitle("PeerTalk")
            .setContentText(sharing?Strings.t("sharing_screen_during_call"):Strings.t("voice_call_in_progress"))
            .setContentIntent(App.open(this)).setSmallIcon(R.drawable.icon).setOngoing(true)
            .addAction(new Notification.Action.Builder(null,Strings.t("end_call"),PendingIntent.getService(this,stopAction,stop,PendingIntent.FLAG_IMMUTABLE|PendingIntent.FLAG_UPDATE_CURRENT)).build())
            .build();
        if(Build.VERSION.SDK_INT>=30)startForeground(4,note,ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE|
            (sharing?ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION:0));
        else if(Build.VERSION.SDK_INT==29)startForeground(4,note,sharing?ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION:0);
        else startForeground(4,note);
    }
    final Runnable check=new Runnable(){
        public void run(){
            if(ending)return;
            JSONObject s=App.run("service");
            if(!App.failure(s).isEmpty())toast(App.failure(s));
            if(!current(s)){finishCall();return;}
            if(!s.optBoolean("sharing")&&projection!=null)stopShare();
            App.ui.postDelayed(this,350);
        }
    };
    boolean current(JSONObject s){
        return !ticket.isEmpty()&&ticket.equals(App.value(s,"ticket"))&&s.optInt("stage")!=0;
    }
    @Override public int onStartCommand(Intent i,int flags,int startId){
        if(i==null){finishCall();return START_NOT_STICKY;}
        String cmd=i.getAction(),token=CallRequest.clean(i.getStringExtra("ticket"));
        if("end".equals(cmd)||"stopCapture".equals(cmd)||"capture".equals(cmd)){
            if(audio==null){stopSelf();return START_NOT_STICKY;}
            if(!ticket.equals(token))return START_NOT_STICKY;
            if("end".equals(cmd))finishCall();
            else if("stopCapture".equals(cmd))stopShare();
            else if(projection==null&&current(App.run("service"))){
                try{foreground(true);capture(i);}
                catch(Exception ex){stopShare();toast(Strings.t("screen_sharing_denied"));}
            }
            return START_NOT_STICKY;
        }
        if(audio!=null){
            if(current(App.run("service")))return START_NOT_STICKY;
            release(false);
        }
        CallRequest request=new CallRequest(cmd,i.getStringExtra("id"),token);
        if(!request.valid()){stopSelf();return START_NOT_STICKY;}
        ending=false;
        ticket=request.ticket;
        stopAction=++nextAction;
        int session=++generation;
        try{
            if(checkSelfPermission(android.Manifest.permission.RECORD_AUDIO)!=android.content.pm.PackageManager.PERMISSION_GRANTED)
                throw new SecurityException();
            foreground(false);
            audio=getSystemService(AudioManager.class);
            focus=new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
              .setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
              .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build())
              .setOnAudioFocusChangeListener(n->{
                  if(ending||session!=generation||!current(App.run("service")))return;
                  if(n==AudioManager.AUDIOFOCUS_LOSS)finishCall();
                  else if(n<0){App.run("mute","on",true);toast(Strings.t("microphone_muted_after_audio_focus_changed"));}
              }).build();
            if(audio.requestAudioFocus(focus)!=AudioManager.AUDIOFOCUS_REQUEST_GRANTED)throw new IllegalStateException();
            audio.setMode(AudioManager.MODE_IN_COMMUNICATION);
            JSONObject result=App.run(cmd,"id",request.id,"ticket",request.ticket);
            String error=App.failure(result),actual=App.value(result,"ticket");
            if(!error.isEmpty()){toast(error);finishCall();}
            else if(actual.isEmpty()||!request.id.equals(App.value(result,"callId"))||
                    (request.incoming()&&!request.matches(actual)))finishCall();
            else {
                ticket=actual;
                foreground(false);
                App.ui.post(check);
            }
        }catch(Exception ex){toast(Strings.t("microphone_permission_and_audio_focus_required"));finishCall();}
        return START_NOT_STICKY;
    }
    void toast(String text){if(!CallRequest.clean(text).isEmpty())Toast.makeText(this,text,Toast.LENGTH_LONG).show();}
    void capture(Intent i){
        Intent data=i.getParcelableExtra("token");
        projection=getSystemService(MediaProjectionManager.class).getMediaProjection(Activity.RESULT_OK,data);
        MediaProjection source=projection;
        projection.registerCallback(new MediaProjection.Callback(){
            @Override public void onStop(){if(projection==source)stopShare();}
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
        if(display==null)throw new IllegalStateException();
        boolean sound=false;
        if(i.getBooleanExtra("sound",false)&&Build.VERSION.SDK_INT>=29){
            try{playback();sound=true;}catch(Exception e){toast(Strings.t("app_audio_capture_unavailable"));}
        }
        String error=App.failure(App.run("capture","sound",sound,"ticket",ticket));
        if(!error.isEmpty()){toast(error);stopShare();}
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
                if(n==960&&playback==rec)App.pcm(block);
            }}finally{rec.release();}
        },"AppSound").start();
    }
    void stopShare(){
        App.run("stopCapture","ticket",ticket);
        AudioRecord old=playback;playback=null;
        if(old!=null)try{old.stop();}catch(Exception ignored){}
        if(display!=null){try{display.release();}catch(RuntimeException ignored){}display=null;}
        if(reader!=null){try{reader.close();}catch(RuntimeException ignored){}reader=null;}
        if(frames!=null){frames.quitSafely();frames=null;}
        MediaProjection p=projection;projection=null;if(p!=null)try{p.stop();}catch(RuntimeException ignored){}
        if(!ending&&audio!=null)try{foreground(false);}catch(RuntimeException ex){finishCall();}
    }
    void finishCall(){release(true);}
    void release(boolean stop){
        if(ending)return;
        ending=true;App.ui.removeCallbacks(check);
        if(!ticket.isEmpty())App.run("end","ticket",ticket);
        stopShare();ticket="";
        if(audio!=null){
            try{
                if(Build.VERSION.SDK_INT>=31)audio.clearCommunicationDevice();
                else{audio.stopBluetoothSco();audio.setBluetoothScoOn(false);audio.setSpeakerphoneOn(false);}
            }catch(SecurityException ignored){}
            try{audio.setMode(AudioManager.MODE_NORMAL);}catch(RuntimeException ignored){}
            if(focus!=null)try{audio.abandonAudioFocusRequest(focus);}catch(RuntimeException ignored){}
        }
        audio=null;focus=null;
        stopForeground(STOP_FOREGROUND_REMOVE);
        if(stop)stopSelf();
    }
    @Override public void onDestroy(){finishCall();super.onDestroy();}
}
