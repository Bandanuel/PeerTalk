package org.peertalk;

// Plain JVM regression checks. No microphone, Android permissions or device required.
public final class BridgeTest {
    private static void check(boolean ok){if(!ok)throw new AssertionError();}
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
        NetworkState<String,String> network=new NetworkState<>("wifi");
        java.util.Set<String> first=java.util.Collections.singleton("local");
        java.util.Set<String> changed=java.util.Collections.singleton("new");
        check(!network.properties("wifi",first));
        check(!network.available("wifi"));
        check(!network.properties("wifi",first));
        check(network.properties("wifi",changed));
        check(!network.properties("wifi",changed));
        check(network.available("mobile"));
        check(!network.lost("wifi")&&!network.properties("wifi",first));
        check(!network.properties("mobile",first));
        check(network.lost("mobile")&&!network.lost("mobile"));
        check(network.available("wifi"));
        check(new NetworkState<String,String>(null).available("wifi"));
        System.out.println("PASS Java network transitions, notice filtering and immutable call requests");
    }
}
