package org.peertalk;

import java.util.Arrays;
import java.util.Collections;

// Plain JVM regression checks. No microphone, Android permissions or device required.
public final class BridgeTest {
    private static void check(boolean ok){if(!ok)throw new AssertionError();}
    private static NetworkState.Link link(String addr,String route,String... dns){
        return new NetworkState.Link(Collections.singleton(addr),Collections.singleton(route),
            Arrays.asList(dns),false,null);
    }
    public static void main(String[] ignored){
        for(String n:new String[]{null,"","  ","null"," null ","NULL"})check(CallRequest.clean(n).isEmpty());
        check("Нет доступа".equals(CallRequest.clean(" Нет доступа ")));
        String open="original";
        CallRequest outgoing=new CallRequest("call",open,"");
        open="different";
        check(outgoing.valid() && outgoing.id.equals("original") && !outgoing.id.equals(open));
        CallRequest answer=new CallRequest("answer","caller","first");
        check(answer.valid() && answer.matches("first") && !answer.matches("later") && !answer.id.equals(open));
        check(!new CallRequest("answer",open,null).valid());
        check(!new CallRequest("call","null","").valid());
        check(!new CallRequest("call",open,"stale").valid());
        check(!new CallRequest("end",open,"first").valid());
        NetworkState<String> network=new NetworkState<>("wifi");
        NetworkState.Link first=link("local","gateway","primary","secondary");
        NetworkState.Link changed=link("new","gateway","primary","secondary");
        check(!network.properties("wifi",first));
        check(!network.available("wifi"));
        check(!network.properties("wifi",link("local","gateway","primary","secondary")));
        // Wi-Fi and its address remain stable while connectivity returns.
        check(!network.capabilities("wifi",true,true));
        check(!network.capabilities("wifi",false,true));
        check(!network.capabilities("wifi",false,true));
        check(network.capabilities("wifi",true,true));
        check(!network.capabilities("wifi",true,true));
        check(network.properties("wifi",link("local","gateway","secondary","primary")));
        check(network.properties("wifi",link("local","next","secondary","primary")));
        check(network.properties("wifi",new NetworkState.Link(Collections.singleton("local"),
            Collections.singleton("next"),Arrays.asList("secondary","primary"),true,"private")));
        check(network.properties("wifi",changed));
        check(!network.properties("wifi",changed));
        check(!network.capabilities("wifi",false,false));
        check(network.available("mobile"));
        check(!network.lost("wifi")&&!network.properties("wifi",first));
        check(!network.properties("mobile",first));
        check(!network.capabilities("mobile",true,true));
        check(!network.capabilities("mobile",true,false));
        check(!network.capabilities("wifi",true,true));
        check(network.capabilities("mobile",true,true));
        check(!network.capabilities("mobile",true,true));
        check(!network.blocked("mobile",false));
        check(!network.blocked("mobile",true));
        check(!network.blocked("wifi",false));
        check(!network.properties("mobile",changed));
        check(!network.capabilities("mobile",false,true));
        check(!network.capabilities("mobile",true,true));
        check(network.blocked("mobile",false));
        check(!network.blocked("mobile",false));
        check(!network.properties("mobile",changed));
        check(network.lost("mobile")&&!network.lost("mobile"));
        check(!network.capabilities("mobile",true,true));
        check(network.available("wifi"));
        check(!network.capabilities("wifi",false,true));
        check(network.capabilities("wifi",true,true));
        check(new NetworkState<String>(null).available("wifi"));
        System.out.println("PASS Java network handoff, DNS, route and access recovery, notice filtering and immutable call requests");
    }
}
