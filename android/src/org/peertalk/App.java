package org.peertalk;
import android.app.*;
import android.content.*;
import android.net.*;
import android.os.*;
import android.security.keystore.*;
import java.security.KeyStore;
import java.util.Arrays;
import java.util.concurrent.*;
import javax.crypto.*;
import javax.crypto.spec.GCMParameterSpec;
import org.json.*;

public final class App extends Application {
    static { System.loadLibrary("peertalk"); }
    static native void trust(App app);
    static native void language(boolean ru);
    static native String boot(App app, String path, boolean ru);
    static native String command(String cmd);
    static native void pixels(byte[] rgba,int w,int h,int stride);
    static native void pcm(short[] data);
    static native byte[] view();
    static volatile String error;
    static volatile boolean ready;
    static final ExecutorService worker=Executors.newSingleThreadExecutor();
    static final Handler ui=new Handler(Looper.getMainLooper());
    static JSONObject obj(Object... pairs) {
        JSONObject o=new JSONObject();
        try{for(int i=0;i<pairs.length;i+=2)o.put((String)pairs[i],pairs[i+1]);}
        catch(JSONException e){throw new IllegalArgumentException(e);}
        return o;
    }
    static String value(JSONObject o,String key){
        return o==null||o.isNull(key)?"":CallRequest.clean(o.optString(key));
    }
    static String failure(JSONObject o){return value(o,"error");}
    static final java.util.ArrayDeque<String> pendingMessages=new java.util.ArrayDeque<>();
    static JSONObject run(String cmd,Object... pairs){
        try{
            JSONObject j=obj(pairs); j.put("cmd",cmd);
            return new JSONObject(command(j.toString()));
        }catch(Exception e){return obj("error",Strings.t("command_failed"));}
    }
    @Override public void onCreate(){
        super.onCreate();
        Strings.ru=getSharedPreferences("ui",0).getBoolean("ru","ru".equals(java.util.Locale.getDefault().getLanguage()));
        NotificationManager nm=getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel("in",Strings.t("messages_and_calls"),NotificationManager.IMPORTANCE_HIGH));
        nm.createNotificationChannel(new NotificationChannel("talk",Strings.t("active_call"),NotificationManager.IMPORTANCE_LOW));
        worker.execute(()->{
            try{
                trust(this);
                JSONObject r=new JSONObject(boot(this,getNoBackupFilesDir().getAbsolutePath(),Strings.ru));
                if(!failure(r).isEmpty()){error=failure(r);return;}
                ready=true;
            }catch(Exception e){error=Strings.t("cannot_start_networking_or_open_profile");return;}
            try{
                ConnectivityManager cm=getSystemService(ConnectivityManager.class);
                Network network=cm.getActiveNetwork();
                NetworkState<Network> state=new NetworkState<>(network);
                if(network!=null){
                    LinkProperties lp=cm.getLinkProperties(network);
                    if(lp!=null)state.properties(network,link(lp));
                    NetworkCapabilities caps=cm.getNetworkCapabilities(network);
                    if(caps!=null)capabilities(state,network,caps);
                }
                cm.registerDefaultNetworkCallback(new ConnectivityManager.NetworkCallback(){
                    private boolean scheduled;
                    private long next;
                    private void changed(){
                        // Coalesce a burst, but never postpone a pending retry indefinitely.
                        ui.post(()->{
                            if(scheduled)return;
                            scheduled=true;
                            ui.postDelayed(()->{
                                scheduled=false;
                                next=android.os.SystemClock.uptimeMillis()+4000;
                                worker.execute(()->run("retry"));
                            },Math.max(900L,next-android.os.SystemClock.uptimeMillis()));
                        });
                    }
                    @Override public void onAvailable(Network net){if(state.available(net))changed();}
                    @Override public void onLinkPropertiesChanged(Network net,LinkProperties properties){
                        if(state.properties(net,link(properties)))changed();
                    }
                    @Override public void onCapabilitiesChanged(Network net,NetworkCapabilities caps){
                        if(capabilities(state,net,caps))changed();
                    }
                    // Delivered on API 29+ when the app's network access changes.
                    @Override public void onBlockedStatusChanged(Network net,boolean blocked){
                        if(state.blocked(net,blocked))changed();
                    }
                    @Override public void onLost(Network net){if(state.lost(net))changed();}
                });
            }catch(RuntimeException e){
                // A callback failure does not close the profile or the Rust endpoint.
                ui.post(()->networkWarning=Strings.t("network_watch_failed"));
            }
        });
    }
    static String networkWarning;
    private static boolean capabilities(NetworkState<Network> state,Network net,NetworkCapabilities caps){
        return state.capabilities(net,caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED),
            caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_SUSPENDED));
    }
    private static NetworkState.Link link(LinkProperties properties){
        java.util.Set<java.net.InetAddress> addresses=new java.util.HashSet<>();
        for(LinkAddress a:properties.getLinkAddresses())addresses.add(a.getAddress());
        java.util.Set<RouteInfo> defaults=new java.util.HashSet<>();
        for(RouteInfo r:properties.getRoutes())if(r.isDefaultRoute())defaults.add(r);
        return new NetworkState.Link(addresses,defaults,properties.getDnsServers(),
            properties.isPrivateDnsActive(),properties.getPrivateDnsServerName());
    }
    public byte[] protect(byte[] input,boolean encrypt) throws Exception {
        final String alias="org.peertalk.profile.v1";
        KeyStore ks=KeyStore.getInstance("AndroidKeyStore");
        ks.load(null);
        if(encrypt&&!ks.containsAlias(alias)){
            KeyGenerator kg=KeyGenerator.getInstance("AES","AndroidKeyStore");
            kg.init(new KeyGenParameterSpec.Builder(alias,KeyProperties.PURPOSE_ENCRYPT|KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256).setRandomizedEncryptionRequired(true).build());
            kg.generateKey();
        }
        SecretKey key=(SecretKey)ks.getKey(alias,null);
        Cipher c=Cipher.getInstance("AES/GCM/NoPadding");
        if(!encrypt){
            if(input.length!=92)throw new IllegalArgumentException();
            c.init(Cipher.DECRYPT_MODE,key,new GCMParameterSpec(128,input,0,12));
            return c.doFinal(input,12,input.length-12);
        }
        try{
            c.init(Cipher.ENCRYPT_MODE,key);
            byte[] body=c.doFinal(input),iv=c.getIV();
            if(iv.length!=12)throw new IllegalStateException();
            byte[] result=Arrays.copyOf(iv,12+body.length);
            System.arraycopy(body,0,result,12,body.length);
            return result;
        }finally{Arrays.fill(input,(byte)0);}
    }
    static PendingIntent open(Context c){
        return PendingIntent.getActivity(c,0,new Intent(c,Main.class),PendingIntent.FLAG_IMMUTABLE|PendingIntent.FLAG_UPDATE_CURRENT);
    }
    public void alert(String text){
        try{
            Notification n=new Notification.Builder(this,"in").setSmallIcon(R.drawable.icon)
                .setContentTitle("PeerTalk").setContentText(text).setContentIntent(open(this))
                .setAutoCancel(true).setVisibility(Notification.VISIBILITY_PRIVATE).build();
            getSystemService(NotificationManager.class).notify(11,n);
        }catch(SecurityException ignored){}
    }
}
