package org.peertalk;
import android.Manifest;
import android.app.*;
import android.content.*;
import android.content.pm.PackageManager;
import android.graphics.*;
import android.graphics.drawable.GradientDrawable;
import android.media.*;
import android.media.projection.MediaProjectionManager;
import android.net.Uri;
import android.os.*;
import android.text.InputType;
import android.view.*;
import android.widget.*;
import android.util.Base64;
import java.io.*;
import java.nio.*;
import java.util.*;
import org.json.*;
import static org.peertalk.App.obj;

public final class Main extends Activity {
    final int green=0xff486939,ink=0xff253522,cream=0xfff7f9ef,berry=0xffac3656,pink=0xffffe3ea,mint=0xffe2efcf;
    LinearLayout root,toolbar,content,footer,callBar;
    ScrollView scroll;
    EditText draft;
    Button sendMessage;
    ImageView screen;
    String peer="",lastCall="",lastRows="",lastError="",captureTicket="";
    CallRequest pending;
    boolean waitingPermission;
    JSONObject snapshot=new JSONObject();
    long rev=0;
    boolean visible,loading,systemSound;
    TextView metrics;
    int dp(int v){return Math.round(getResources().getDisplayMetrics().density*v);}
    LinearLayout box(boolean horizontal){
        LinearLayout l=new LinearLayout(this);
        l.setOrientation(horizontal?LinearLayout.HORIZONTAL:LinearLayout.VERTICAL);
        l.setGravity(horizontal?Gravity.CENTER_VERTICAL:Gravity.START);return l;
    }
    LinearLayout row(LinearLayout parent){LinearLayout b=box(true);parent.addView(b,-1,-2);return b;}
    void flex(LinearLayout l,View v){l.addView(v,new LinearLayout.LayoutParams(0,-2,1));}
    void fill(View v,int color,int radius){
        GradientDrawable d=new GradientDrawable();d.setColor(color);d.setCornerRadius(dp(radius));v.setBackground(d);
    }
    TextView text(String t,int size,int color){
        TextView v=new TextView(this);v.setText(t);v.setTextColor(color);v.setTextSize(size);
        v.setPadding(dp(10),dp(8),dp(10),dp(8));return v;
    }
    Button button(String label, Runnable action){
        Button b=new Button(this);b.setAllCaps(false);b.setText(label);b.setTextSize(14);
        b.setMinWidth(0);b.setMinimumWidth(dp(46));b.setMinHeight(dp(48));b.setMinimumHeight(dp(48));
        b.setTextColor(green);b.setPadding(dp(10),0,dp(10),0);b.setBackgroundColor(Color.TRANSPARENT);
        b.setOnClickListener(v->action.run());return b;
    }
    Button solid(String label,int color,Runnable action){
        Button b=button(label,action);fill(b,color,16);b.setTextColor(Color.WHITE);return b;
    }
    EditText input(String hint){EditText e=new EditText(this);e.setHint(hint);e.setTextSize(16);e.setTextColor(ink);e.setMaxLines(4);return e;}
    void say(String raw){
        String s=CallRequest.clean(raw);
        if(s.isEmpty())return;
        if(visible)Toast.makeText(this,s,Toast.LENGTH_LONG).show();
        else {
            if(App.pendingMessages.size()>=16)App.pendingMessages.removeFirst();
            App.pendingMessages.addLast(s);
        }
    }
    void send(String cmd,Object... pairs){
        if(cmd.equals("send")){
            if(!sendMessage.isEnabled())return;
            sendMessage.setEnabled(false);
        }
        App.worker.execute(()->{
            JSONObject r=App.run(cmd,pairs);
            App.ui.post(()->{
                if(cmd.equals("send"))sendMessage.setEnabled(true);
                if(!App.failure(r).isEmpty())say(App.failure(r));
                else if(!App.value(r,"notice").isEmpty())say(App.value(r,"notice"));
                else if(cmd.equals("send")&&peer.equals(pairs[1])&&draft.getText().toString().equals(pairs[3]))draft.setText("");
                rev=0;
            });
        });
    }
    @Override public void onCreate(Bundle b){
        super.onCreate(b);
        root=box(false);root.setBackgroundColor(cream);root.setPadding(dp(10),dp(6),dp(10),dp(6));
        root.setOnApplyWindowInsetsListener((v,i)->{
            if(Build.VERSION.SDK_INT>=35){
                Insets edge=i.getInsets(WindowInsets.Type.systemBars()|WindowInsets.Type.ime()|WindowInsets.Type.displayCutout());
                v.setPadding(edge.left+dp(10),edge.top,edge.right+dp(10),edge.bottom);
            }return i;
        });
        getWindow().getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR);
        toolbar=row(root);callBar=box(false);root.addView(callBar,-1,-2);
        screen=new ImageView(this);screen.setAdjustViewBounds(true);screen.setVisibility(View.GONE);
        root.addView(screen,-1,dp(152));
        scroll=new ScrollView(this);content=box(false);scroll.addView(content);
        root.addView(scroll,new LinearLayout.LayoutParams(-1,0,1));
        footer=row(root);draft=input(Strings.t("message_3"));flex(footer,draft);
        sendMessage=solid(Strings.t("send"),green,()->send("send","id",peer,"text",draft.getText().toString()));
        footer.addView(sendMessage);
        footer.setVisibility(View.GONE);setContentView(root);
        content.addView(text(Strings.t("peertalk_opening_profile"),20,green));
        if(b!=null){
            peer=b.getString("peer","");
            if(b.containsKey("action")){
                pending=new CallRequest(b.getString("action"),b.getString("target"),b.getString("ticket"));
                waitingPermission=b.getBoolean("waiting");
            }
            captureTicket=b.getString("capture","");
            systemSound=b.getBoolean("sound");
        }
        if(b==null&&Build.VERSION.SDK_INT>=33&&!allowed(Manifest.permission.POST_NOTIFICATIONS))requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS},30);
    }
    @Override protected void onSaveInstanceState(Bundle b){
        super.onSaveInstanceState(b);
        b.putString("peer",peer);
        b.putString("capture",captureTicket);
        b.putBoolean("sound",systemSound);
        if(pending!=null){
            b.putString("action",pending.action);
            b.putString("target",pending.id);
            b.putString("ticket",pending.ticket);
            b.putBoolean("waiting",waitingPermission);
        }
    }
    @Override public void onResume(){
        super.onResume();visible=true;rev=0;
        while(!App.pendingMessages.isEmpty())say(App.pendingMessages.removeFirst());
        resumeCall();
        App.ui.post(refresh);App.ui.post(frames);
    }
    @Override public void onPause(){visible=false;App.ui.removeCallbacks(refresh);App.ui.removeCallbacks(frames);super.onPause();}
    @Override public void onBackPressed(){if(peer.isEmpty())super.onBackPressed();else select("");}
    void select(String id){
        footer.setVisibility(View.GONE);
        toolbar.removeAllViews();
        peer=id;rev=0;draft.setText("");lastRows="";content.removeAllViews();
        if(!id.isEmpty())send("read","id",id);
    }
    final Runnable refresh=new Runnable(){
        public void run(){
            if(!visible)return;
            if(App.networkWarning!=null){say(App.networkWarning);App.networkWarning=null;}
            if(App.error!=null){content.removeAllViews();content.addView(text(App.error,16,berry));content.addView(button(Strings.t("profiles"),Main.this::profiles));return;}
            if(App.ready&&!loading){
                loading=true;
                String id=peer;long previous=rev;
                App.worker.execute(()->{
                    JSONObject s=App.run("state","id",id,"rev",previous);
                    App.ui.post(()->{
                        loading=false;
                        if(!visible||!id.equals(peer)||previous!=rev)return;
                        String error=App.failure(s);
                        if(!error.isEmpty()&&!error.equals(lastError))say(error);
                        lastError=error;
                        if(!error.isEmpty())return;
                        // Only a visible, current Activity can consume an asynchronous notice.
                        say(App.value(App.run("notice"),"notice"));
                        if(s.has("rows")){snapshot=s;rev=s.optLong("rev");render();}
                        call(s);
                    });
                });
            }
            App.ui.postDelayed(this,lastCall.isEmpty()?900:420);
        }
    };
    final Runnable frames=new Runnable(){
        public void run(){
            if(!visible)return;
            if(screen.getVisibility()==View.VISIBLE){
                byte[] b=App.view();
                if(b!=null&&b.length>=8){
                    ByteBuffer bb=ByteBuffer.wrap(b).order(ByteOrder.LITTLE_ENDIAN);
                    int w=bb.getInt(),h=bb.getInt();
                    if(w>0&&w<=1280&&h>0&&h<=720&&bb.remaining()==3*w*h){
                        int[] rgb=new int[w*h];
                        for(int i=0;i<rgb.length;i++)rgb[i]=0xff000000|((bb.get()&255)<<16)|((bb.get()&255)<<8)|(bb.get()&255);
                        screen.setImageBitmap(Bitmap.createBitmap(rgb,w,h,Bitmap.Config.ARGB_8888));
                    }
                }
            }
            App.ui.postDelayed(this,screen.getVisibility()==View.VISIBLE?100:600);
        }
    };
    void render(){
        JSONArray rows=snapshot.optJSONArray("rows");
        if(rows==null)return;
        toolbar.removeAllViews();footer.setVisibility(View.GONE);
        if(peer.isEmpty()){
            TextView brand=text("PeerTalk",23,green);brand.setTypeface(Typeface.DEFAULT_BOLD);flex(toolbar,brand);
            toolbar.addView(button(Strings.t("profile"),this::settings));toolbar.addView(solid(Strings.t("add_a_friend"),green,this::add));
            content.removeAllViews();
            LinearLayout me=box(false);fill(me,mint,18);content.addView(me,-1,-2);
            me.addView(text(snapshot.optString("name"),18,ink));
            LinearLayout line=row(me);
            flex(line,button(Strings.t("my_id"),()->identity(snapshot.optString("me"),true)));
            flex(line,button(Strings.t("create_group"),this::group));
            content.addView(text(snapshot.optString("network"),13,green));
            if(rows.length()==0)content.addView(text(Strings.t("choose_add_a_friend_and_paste"),16,ink));
            for(int i=0;i<rows.length();i++){
                JSONObject item=rows.optJSONObject(i);String key=item.optString("id");
                String status=item.optString("status");
                String sub=status.equals("Incoming")?Strings.t("contact_request_2"):status.equals("Join")?Strings.t("group_invitation"):
                  status.equals("Blocked")?Strings.t("blocked"):App.value(item,"route");
                LinearLayout r=row(content);r.setMinimumHeight(dp(72));
                String name=item.optString("name","?");
                TextView mark=text(name.isEmpty()?"?":name.substring(0,name.offsetByCodePoints(0,1)).toUpperCase(Locale.ROOT),18,green);
                mark.setGravity(Gravity.CENTER);fill(mark,i%2==0?mint:pink,23);r.addView(mark,dp(46),dp(46));
                LinearLayout labels=box(false);flex(r,labels);
                labels.addView(text(name,17,ink));labels.addView(text(sub,12,green));
                if(status.equals("Incoming"))r.addView(text("!",20,berry));else if(item.optInt("unread")>0)r.addView(text(""+item.optInt("unread"),15,berry));
                r.setOnClickListener(v->select(key));
            }
            return;
        }
        toolbar.addView(button(Strings.t("chats"),()->select("")));
        JSONObject item=null;
        for(int i=0;i<rows.length();i++)if(rows.optJSONObject(i).optString("id").equals(peer))item=rows.optJSONObject(i);
        if(item==null){select("");return;}
        String st=item.optString("status");boolean open=st.equals("Friend")||st.equals("Group");
        TextView title=text(item.optString("name"),17,ink);title.setMaxLines(2);flex(toolbar,title);
        String target=peer;
        if(!target.startsWith("g-"))toolbar.addView(button("ID",()->identity(target,false)));
        if(open)toolbar.addView(button(Strings.t("ringtone"),()->start(new CallRequest("call",target,""))));
        footer.setVisibility(open?View.VISIBLE:View.GONE);
        JSONArray messages=snapshot.optJSONArray("messages");
        String key=peer+st+item.optString("route")+String.valueOf(messages);
        if(key.equals(lastRows))return;
        lastRows=key;content.removeAllViews();content.addView(text(item.optString("route"),12,green));
        if(!target.startsWith("g-"))content.addView(button(Strings.t("connection_diagnostics"),()->diagnostics(target)));
        if(st.equals("Incoming")){
            LinearLayout a=row(content);flex(a,solid(Strings.t("accept"),green,()->send("accept","id",peer)));
            flex(a,button(Strings.t("decline"),()->send("decline","id",peer)));
        }else if(st.equals("Join"))content.addView(solid(Strings.t("join"),green,()->send("join","id",peer)));
        if(st.equals("Pending")||st.equals("Delivered")||st.equals("Accepting")){
            content.addView(text(st.equals("Delivered")?Strings.t("request_receipt"):st.equals("Accepting")?Strings.t("request_confirm"):Strings.t("request_saved"),14,ink));
            content.addView(button(Strings.t("try_again"),()->send("retry-contact","id",target)));
            if(!st.equals("Accepting"))content.addView(button(Strings.t("cancel_request"),()->send("cancel-request","id",target)));
        }
        if(st.equals("Cancelled")||st.equals("Declined"))content.addView(button(Strings.t("send_your_own_request"),()->send("request-again","id",target)));
        if(!open&&!peer.startsWith("g-")){TextView id=text(peer,13,ink);id.setTextIsSelectable(true);content.addView(id);}
        if(messages!=null)for(int i=0;i<messages.length();i++){
            JSONObject m=messages.optJSONObject(i);boolean own=m.optBoolean("me");
            LinearLayout r=row(content);r.setGravity(own?Gravity.END:Gravity.START);
            r.setPadding(own?dp(34):0,dp(4),own?0:dp(34),dp(4));
            TextView bubble=text((!own&&peer.startsWith("g-")?m.optString("author")+"\n":"")+m.optString("text"),16,ink);
            if(own){
                switch(m.optInt("state",-1)){
                    case 0: bubble.append(Strings.t("queued")); break;
                    case 1: bubble.append(Strings.t("delivered")); break;
                    case 2: bubble.append(Strings.t("read")); break;
                    case 3: bubble.append(Strings.t("incomplete_delivery")); break;
                }
            }
            fill(bubble,own?mint:0xffffffff,16);bubble.setTextIsSelectable(true);r.addView(bubble,-2,-2);
        }
        if(item.optInt("unread")>0)send("read","id",peer);
        if(open)scroll.post(()->scroll.fullScroll(View.FOCUS_DOWN));
    }
    void call(JSONObject s){
        int n=s.optInt("stage");
        boolean share=s.optBoolean("sharing");
        boolean show=n==3&&(s.optBoolean("viewing")||share);
        screen.setVisibility(show?View.VISIBLE:View.GONE);if(!show)screen.setImageDrawable(null);
        String ticket=App.value(s,"ticket"),target=App.value(s,"callId");
        String key=n==0?"":n+ticket+s.optString("call")+s.optBoolean("muted")+share+s.optString("peers");
        if(metrics!=null)metrics.setText(s.optString("stats"));
        if(key.equals(lastCall))return;
        lastCall=key;callBar.removeAllViews();metrics=null;
        if(n==0)return;
        fill(callBar,pink,18);
        callBar.addView(text((n==2?Strings.t("incoming_call"):n==1?Strings.t("calling"):Strings.t("in_call"))+s.optString("call"),16,ink));
        LinearLayout bar=row(callBar);
        if(n==2)flex(bar,solid(Strings.t("reply"),green,()->start(new CallRequest("answer",target,ticket))));
        if(n==3){
            boolean muted=s.optBoolean("muted");
            flex(bar,button(muted?Strings.t("unmute_mic"):Strings.t("mute_mic"),()->send("mute","on",!muted)));
            flex(bar,button(Strings.t("audio"),()->routes(s.optJSONArray("peers"))));
            flex(bar,button(share?Strings.t("stop"):Strings.t("screen"),()->{if(share)service("stopCapture",ticket);else project(ticket);}));
        }
        flex(bar,solid(n==2?Strings.t("decline"):n==1?Strings.t("cancel"):Strings.t("end_call"),berry,()->{
            if(pending!=null&&pending.matches(ticket))pending=null;
            send("end","ticket",ticket);
        }));
        if(n==3){metrics=text(s.optString("stats"),11,green);callBar.addView(metrics);}
    }
    void copy(String s){
        if(s==null||s.isEmpty()){say(Strings.t("id_unavailable"));return;}
        getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText("PeerTalk",s));say(Strings.t("text_copied"));
    }
    // Android may filter multicast on Wi-Fi. Keep the lock only for these two dialogs.
    void nearbyWindow(AlertDialog dialog){
        try{
            android.net.wifi.WifiManager wifi=getApplicationContext().getSystemService(android.net.wifi.WifiManager.class);
            if(wifi==null)return;
            android.net.wifi.WifiManager.MulticastLock lock=wifi.createMulticastLock("PeerTalk nearby");
            lock.setReferenceCounted(false);lock.acquire();
            dialog.setOnDismissListener(d->{if(lock.isHeld())lock.release();});
        }catch(RuntimeException ignored){}
    }
    void identity(String id,boolean own){
        JSONObject contact=own?null:App.run("contact-id","id",id);
        if(!App.failure(contact).isEmpty()){say(App.failure(contact));return;}
        String full=own?id:App.value(contact,"text");
        if(full.isEmpty()){say(Strings.t("id_unavailable"));return;}
        TextView value=text(full,16,ink);value.setTextIsSelectable(true);
        LinearLayout panel=box(false);ScrollView sv=new ScrollView(this);sv.addView(panel);
        if(own){
            JSONObject data=App.run("id-info");
            if(!App.failure(data).isEmpty()){say(App.failure(data));return;}
            panel.addView(solid(Strings.t("copy_link"),green,()->copy(App.value(data,"link"))));
            int side=data.optInt("side");
            byte[] pixels=Base64.decode(App.value(data,"pixels"),Base64.DEFAULT);
            if(side>0&&side<=192&&pixels.length==side*side){
                int[] rgb=new int[pixels.length];
                for(int i=0;i<rgb.length;i++)rgb[i]=pixels[i]==0?Color.BLACK:Color.WHITE;
                Bitmap b=Bitmap.createBitmap(rgb,side,side,Bitmap.Config.ARGB_8888);
                int size=side*Math.max(1,dp(180)/side);
                ImageView qr=new ImageView(this);qr.setImageBitmap(Bitmap.createScaledBitmap(b,size,size,false));
                qr.setScaleType(ImageView.ScaleType.CENTER);panel.addView(qr,-1,size);
            }
            panel.addView(text(Strings.t("link_info"),14,ink));
            String code=App.value(data,"nearby");
            if(!code.isEmpty()){
                panel.addView(text(Strings.t("nearby_title"),14,ink));panel.addView(text(code,19,berry));
                panel.addView(button(Strings.t("nearby_copy"),()->copy(code)));
            }
            LinearLayout more=box(false);more.setVisibility(View.GONE);
            panel.addView(button(Strings.t("full_id_options"),()->more.setVisibility(more.getVisibility()==View.VISIBLE?View.GONE:View.VISIBLE)));
            more.addView(value);more.addView(text(Strings.t("this_invitation_contains_ip_addresses_and"),14,ink));
            TextView hint=text("",14,ink);
            more.addView(hint);
            View share=button(Strings.t("copy_invitation"),()->{
                JSONObject inv=App.run("invite");
                if(!App.failure(inv).isEmpty())say(App.failure(inv));else copy(App.value(inv,"text"));
            });
            more.addView(share);panel.addView(more);
            share.setEnabled(false);
            Runnable refresh=new Runnable(){
                public void run(){
                    if(!hint.isAttachedToWindow())return;
                    if(more.getVisibility()==View.VISIBLE){
                        JSONObject state=App.run("invite-status");
                        hint.setText(App.value(state,"status"));
                        share.setEnabled(state.optBoolean("enabled"));
                    }
                    hint.postDelayed(this,1500);
                }
            };
            more.post(refresh);
        }else panel.addView(value);
        AlertDialog dialog=new AlertDialog.Builder(this).setTitle(own?Strings.t("my_id"):Strings.t("contact_id")).setView(sv)
            .setPositiveButton(own?Strings.t("copy_my_id"):Strings.t("copy_contact_id"),(d,w)->copy(full))
            .setNegativeButton(Strings.t("close"),null).show();
        if(own)nearbyWindow(dialog);
        else{
            boolean blocked=contact.optBoolean("blocked");
            String action=blocked?"unblock":"block";
            String title=blocked?Strings.t("unblock"):Strings.t("block");
            panel.addView(button(title,()->{
                dialog.dismiss();
                confirmContact(id,action,title,blocked?Strings.t("unblock_send_request"):Strings.t("block_this_person_and_disconnect"));
            }));
            if(!blocked)panel.addView(button(Strings.t("remove_contact"),()->{
                dialog.dismiss();
                confirmContact(id,"remove",Strings.t("remove_contact"),Strings.t("remove_contact_mobile"));
            }));
        }
    }
    void confirmContact(String id,String action,String title,String message){
        new AlertDialog.Builder(this).setTitle(title).setMessage(message)
            .setPositiveButton(title,(d,w)->send(action,"id",id))
            .setNegativeButton(Strings.t("cancel_2"),null).show();
    }
    void diagnostics(String id){
        App.worker.execute(()->{
            JSONObject r=App.run("diagnostics","id",id);
            App.ui.post(()->{
                if(!visible||!peer.equals(id))return;
                if(!App.failure(r).isEmpty()){say(App.failure(r));return;}
                TextView detail=text(App.value(r,"text"),13,ink);detail.setTextIsSelectable(true);
                ScrollView sv=new ScrollView(this);LinearLayout box=box(false);sv.addView(box);
                box.addView(button(Strings.t("copy_report"),()->copy(App.value(r,"text"))));box.addView(detail);
                new AlertDialog.Builder(this).setTitle(Strings.t("connection_diagnostics")).setView(sv)
                  .setPositiveButton(Strings.t("check_connection"),(d,w)->send("check-link","id",id))
                  .setNeutralButton(Strings.t("refresh"),(d,w)->diagnostics(id))
                  .setNegativeButton(Strings.t("close"),null).show();
            });
        });
    }
    void profiles(){
        App.worker.execute(()->{
            JSONObject r=App.run("profiles");
            App.ui.post(()->{
                if(!visible)return;
                if(!App.failure(r).isEmpty()){say(App.failure(r));return;}
                JSONArray list=r.optJSONArray("profiles");
                if(list==null)return;
                String[] names=new String[list.length()+1];
                names[0]=Strings.t("create_separate_profile");
                for(int i=0;i<list.length();i++)names[i+1]=list.optJSONObject(i).optString("title");
                new AlertDialog.Builder(this).setTitle(Strings.t("profiles")).setItems(names,(d,i)->{
                    String tag=i==0?"":list.optJSONObject(i-1).optString("tag");
                    new AlertDialog.Builder(this).setTitle(names[i]).setMessage(i==0?
                      Strings.t("you_will_get_a_new_id"):
                      Strings.t("the_selected_profile_will_open_after"))
                    .setPositiveButton(i==0?Strings.t("create"):Strings.t("select"),(dialog,w)->switchProfile(tag))
                    .setNegativeButton(Strings.t("cancel_2"),null).show();
                }).setNegativeButton(Strings.t("close"),null).show();
            });
        });
    }
    void switchProfile(String tag){
        App.worker.execute(()->{
            JSONObject r=App.run(tag.isEmpty()?"create-profile":"switch-profile","tag",tag);
            App.ui.post(()->{
                if(!App.failure(r).isEmpty())say(App.failure(r));
                else restart();
            });
        });
    }
    void restart(){
        App.error=Strings.t("profile_selected_reopen_peertalk");
        if(visible)new AlertDialog.Builder(this).setMessage(App.error).setCancelable(false)
            .setPositiveButton(Strings.t("close"),(d,w)->{finishAndRemoveTask();android.os.Process.killProcess(android.os.Process.myPid());}).show();
        else {finishAndRemoveTask();android.os.Process.killProcess(android.os.Process.myPid());}
    }
    void add(){
        EditText id=input(Strings.t("friend_input"));
        id.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS|InputType.TYPE_TEXT_FLAG_MULTI_LINE);
        id.setFilters(new android.text.InputFilter[]{new android.text.InputFilter.LengthFilter(4096)});
        LinearLayout panel=box(false);ScrollView sv=new ScrollView(this);sv.addView(panel);panel.addView(id);
        panel.addView(button(Strings.t("paste"),()->{
            ClipData clip=getSystemService(ClipboardManager.class).getPrimaryClip();
            if(clip!=null&&clip.getItemCount()>0)id.setText(clip.getItemAt(0).getText());
        }));
        TextView preview=text(Strings.t("friend_help"),14,green);panel.addView(preview);
        AlertDialog dialog=new AlertDialog.Builder(this).setTitle(Strings.t("add_a_friend")).setView(sv)
          .setPositiveButton(Strings.t("send_request"),(d,w)->send("add","text",id.getText().toString(),"preview",preview.getText().toString()))
          .setNegativeButton(Strings.t("cancel_2"),null).show();
        nearbyWindow(dialog);
        Button ok=dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        ok.setEnabled(false);
        id.addTextChangedListener(new android.text.TextWatcher(){
            public void beforeTextChanged(CharSequence s,int start,int count,int after){}
            public void onTextChanged(CharSequence s,int start,int before,int count){}
            public void afterTextChanged(android.text.Editable s){
                String code=s.toString();
                ok.setEnabled(false);
                if(code.trim().isEmpty()){preview.setText(Strings.t("friend_help"));return;}
                JSONObject r=App.run("preview","text",code);
                String error=App.failure(r);
                preview.setTextColor(error.isEmpty()?green:berry);
                preview.setText(error.isEmpty()?App.value(r,"text"):error);
                ok.setEnabled(error.isEmpty()&&!App.value(r,"text").isEmpty());
            }
        });
    }
    void group(){
        LinearLayout panel=box(false);EditText name=input(Strings.t("name"));panel.addView(name);
        JSONArray rows=snapshot.optJSONArray("rows");Set<String> ids=new LinkedHashSet<>();
        for(int i=0;i<rows.length();i++){
            JSONObject o=rows.optJSONObject(i);if(!o.optString("status").equals("Friend"))continue;
            CheckBox b=new CheckBox(this);b.setText(o.optString("name"));panel.addView(b);
            b.setOnCheckedChangeListener((v,on)->{if(on)ids.add(o.optString("id"));else ids.remove(o.optString("id"));});
        }
        ScrollView sv=new ScrollView(this);sv.addView(panel);
        new AlertDialog.Builder(this).setTitle(Strings.t("new_group")).setView(sv).setPositiveButton(Strings.t("create"),
          (d,w)->send("group","text",name.getText().toString(),"members",new JSONArray(ids))).setNegativeButton(Strings.t("cancel_2"),null).show();
    }
    Spinner choice(LinearLayout p,String[] names,String key){
        Spinner b=new Spinner(this);ArrayAdapter<String> a=new ArrayAdapter<>(this,android.R.layout.simple_spinner_dropdown_item,names);
        b.setAdapter(a);b.setSelection(snapshot.optInt(key));p.addView(b,-1,dp(50));return b;
    }
    void settings(){
        LinearLayout p=box(false);p.setPadding(dp(16),0,dp(16),0);
        EditText name=input(Strings.t("name_2"));name.setText(snapshot.optString("name"));p.addView(name);
        Spinner quality=choice(p,new String[]{Strings.t("economy"),Strings.t("standard"),Strings.t("high"),Strings.t("music")},"quality");
        Spinner echo=choice(p,new String[]{Strings.t("echo_off"),Strings.t("echo_auto"),Strings.t("echo_on")},"echo");
        Spinner noise=choice(p,new String[]{Strings.t("noise_off"),Strings.t("noise_light"),Strings.t("noise_normal")},"noise");
        CheckBox gain=new CheckBox(this);gain.setText(Strings.t("auto_gain"));gain.setChecked(snapshot.optBoolean("agc"));p.addView(gain);
        p.addView(button(Strings.t("profiles"),this::profiles));
        final AlertDialog settingsDialog=new AlertDialog.Builder(this).setTitle(Strings.t("profile_and_voice")).create();
        p.addView(button("English / Русский",()->{
            boolean saved=getSharedPreferences("ui",0).edit().putBoolean("ru",!Strings.ru).commit();
            if (!saved) { say(Strings.t("save_language_failed")); return; }
            Strings.ru=!Strings.ru;
            App.language(Strings.ru);
            settingsDialog.dismiss();
            recreate();
        }));
        p.addView(button(Strings.t("check_network"),()->send("retry")));
        p.addView(button(Strings.t("save_profile"),()->document(true)));
        p.addView(button(Strings.t("restore_backup"),()->document(false)));
        ScrollView sv=new ScrollView(this);sv.addView(p);
        settingsDialog.setView(sv);
        settingsDialog.setButton(AlertDialog.BUTTON_POSITIVE,Strings.t("save"),(d,w)->
          send("settings","text",name.getText().toString(),"quality",quality.getSelectedItemPosition(),"echo",echo.getSelectedItemPosition(),
            "noise",noise.getSelectedItemPosition(),"agc",gain.isChecked()));
        settingsDialog.setButton(AlertDialog.BUTTON_NEGATIVE,Strings.t("close"),(android.content.DialogInterface.OnClickListener)null);
        settingsDialog.show();
    }
    boolean allowed(String p){return checkSelfPermission(p)==PackageManager.PERMISSION_GRANTED;}
    String check(CallRequest request){
        if(!request.valid())return Strings.t("cannot_call_check_the_recipient");
        return App.failure(App.run("check-"+request.action,"id",request.id,"ticket",request.ticket));
    }
    void reject(CallRequest request,String reason){
        if(request.incoming()&&!request.ticket.isEmpty())send("end","ticket",request.ticket);
        say(reason);
    }
    void start(CallRequest request){
        if(pending!=null||waitingPermission)return;
        String error=check(request);
        if(!error.isEmpty()){reject(request,error);return;}
        pending=request;
        if(!allowed(Manifest.permission.RECORD_AUDIO)){
            waitingPermission=true;
            requestPermissions(new String[]{Manifest.permission.RECORD_AUDIO},20);
        }else resumeCall();
    }
    void resumeCall(){
        if(!visible||waitingPermission||pending==null)return;
        CallRequest request=pending;pending=null;
        if(!allowed(Manifest.permission.RECORD_AUDIO)){reject(request,Strings.t("microphone_permission_required_for_calls"));return;}
        String error=check(request);
        if(!error.isEmpty()){reject(request,error);return;}
        try{
            startForegroundService(new Intent(this,CallService.class).setAction(request.action)
                .putExtra("id",request.id).putExtra("ticket",request.ticket));
        }catch(RuntimeException e){reject(request,Strings.t("the_system_prevented_call_startup"));}
    }
    void service(String action,String ticket){
        try{startService(new Intent(this,CallService.class).setAction(action).putExtra("ticket",ticket));}
        catch(RuntimeException e){say(Strings.t("cannot_change_screen_sharing"));}
    }
    @Override public void onRequestPermissionsResult(int code,String[] names,int[] results){
        super.onRequestPermissionsResult(code,names,results);
        if(code!=20)return;
        waitingPermission=false;
        if(pending==null)return;
        if(results.length==0||results[0]!=PackageManager.PERMISSION_GRANTED){
            CallRequest request=pending;pending=null;
            reject(request,Strings.t("microphone_permission_required_for_calls"));
        }else resumeCall();
    }
    void routes(JSONArray peers){
        AudioManager audio=getSystemService(AudioManager.class);
        LinearLayout p=box(false);
        if(Build.VERSION.SDK_INT>=31){
            if(!allowed(Manifest.permission.BLUETOOTH_CONNECT))p.addView(button(Strings.t("allow_bluetooth"),()->requestPermissions(new String[]{Manifest.permission.BLUETOOTH_CONNECT},21)));
            try{for(AudioDeviceInfo dev:audio.getAvailableCommunicationDevices()){
                String label=dev.getType()==AudioDeviceInfo.TYPE_BUILTIN_EARPIECE?Strings.t("phone"):dev.getType()==AudioDeviceInfo.TYPE_BUILTIN_SPEAKER?Strings.t("speaker"):dev.getProductName().toString();
                p.addView(button(label,()->{if(!audio.setCommunicationDevice(dev))say(Strings.t("device_unavailable"));}));
            }}catch(SecurityException e){say(Strings.t("check_bluetooth_permission"));}
        }else{
            p.addView(button(Strings.t("speaker"),()->{audio.stopBluetoothSco();audio.setBluetoothScoOn(false);audio.setSpeakerphoneOn(true);}));
            p.addView(button(Strings.t("phone_or_headset"),()->{audio.stopBluetoothSco();audio.setBluetoothScoOn(false);audio.setSpeakerphoneOn(false);}));
            p.addView(button("Bluetooth",()->{audio.setSpeakerphoneOn(false);audio.startBluetoothSco();audio.setBluetoothScoOn(true);}));
        }
        if(peers!=null)for(int i=0;i<peers.length();i++){
            JSONObject o=peers.optJSONObject(i);int gain=o.optInt("volume");
            TextView label=text(o.optString("name")+" · "+gain+"%",15,ink);p.addView(label);
            SeekBar b=new SeekBar(this);b.setMax(200);b.setProgress(gain);p.addView(b,-1,dp(48));
            b.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener(){
                public void onProgressChanged(SeekBar v,int n,boolean user){label.setText(o.optString("name")+" · "+n+"%");}
                public void onStartTrackingTouch(SeekBar v){}
                public void onStopTrackingTouch(SeekBar v){send("volume","id",o.optString("id"),"volume",v.getProgress());}
            });
        }
        ScrollView sv=new ScrollView(this);sv.addView(p);
        new AlertDialog.Builder(this).setTitle(Strings.t("devices_and_volume")).setView(sv).setPositiveButton(Strings.t("done"),null).show();
    }
    void project(String ticket){
        if(!captureTicket.isEmpty())return;
        CheckBox audio=new CheckBox(this);audio.setText(Strings.t("share_permitted_app_audio"));audio.setEnabled(Build.VERSION.SDK_INT>=29);
        new AlertDialog.Builder(this).setTitle(Strings.t("share_with_call_participants")).setMessage(Strings.t("hide_personal_information_and_notifications_before"))
          .setView(audio).setPositiveButton(Strings.t("choose_screen"),(d,w)->{
              captureTicket=ticket;systemSound=audio.isChecked();
              try{startActivityForResult(getSystemService(MediaProjectionManager.class).createScreenCaptureIntent(),40);}
              catch(RuntimeException e){captureTicket="";say(Strings.t("screen_sharing_unavailable"));}
          }).setNegativeButton(Strings.t("cancel_2"),null).show();
    }
    void document(boolean export){
        Intent d=new Intent(export?Intent.ACTION_CREATE_DOCUMENT:Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE);
        d.setType(export?"application/octet-stream":"*/*");
        if(export)d.putExtra(Intent.EXTRA_TITLE,"PeerTalk.ptbackup");
        try{startActivityForResult(d,export?41:42);}
        catch(RuntimeException e){say(Strings.t("check_file_and_password"));}
    }
    @Override protected void onActivityResult(int code,int status,Intent data){
        super.onActivityResult(code,status,data);
        if(status!=RESULT_OK||data==null){if(code==40)captureTicket="";return;}
        if(code==40){
            if(!captureTicket.isEmpty()&&captureTicket.equals(App.value(App.run("service"),"ticket"))){
                try{startForegroundService(new Intent(this,CallService.class).setAction("capture").putExtra("token",data)
                        .putExtra("ticket",captureTicket).putExtra("sound",systemSound));}
                catch(RuntimeException e){say(Strings.t("screen_sharing_unavailable"));}
            }
            captureTicket="";return;
        }
        if((code!=41&&code!=42)||data.getData()==null)return;
        Uri uri=data.getData();
        EditText pass=input(Strings.t("password_at_least_12_characters_2"));
        pass.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_PASSWORD);
        new AlertDialog.Builder(this).setTitle(code==41?Strings.t("protect_profile"):Strings.t("restore_profile"))
          .setMessage(Strings.t("this_transfers_your_id_name_and"))
          .setView(pass).setNegativeButton(Strings.t("cancel_2"),null).setPositiveButton(code==41?Strings.t("export"):Strings.t("restore_2"),(d,w)->{
              String secret=pass.getText().toString();pass.setText("");
              App.worker.execute(()->backup(code,uri,secret));
          }).show();
    }
    void backup(int code,Uri uri,String secret){
        try{
            if(code==41){
                JSONObject r=App.run("backup","pass",secret);
                if(!App.failure(r).isEmpty()){App.ui.post(()->say(App.failure(r)));return;}
                try(OutputStream os=getContentResolver().openOutputStream(uri,"wt")){os.write(Base64.decode(r.optString("data"),Base64.DEFAULT));}
                App.ui.post(()->say(Strings.t("encrypted_profile_saved")));
            }else{
                ByteArrayOutputStream buf=new ByteArrayOutputStream();
                try(InputStream in=getContentResolver().openInputStream(uri)){
                    byte[] b=new byte[4096];int n;
                    while((n=in.read(b))!=-1){if(buf.size()+n>100000)throw new IOException();buf.write(b,0,n);}
                }
                JSONObject r=App.run("restore","pass",secret,"data",Base64.encodeToString(buf.toByteArray(),Base64.NO_WRAP));
                App.ui.post(()->{
                    if(!App.failure(r).isEmpty())say(App.failure(r));
                    else restart();
                });
            }
        }catch(Exception e){App.ui.post(()->say(Strings.t("check_file_and_password")));}
    }
}
