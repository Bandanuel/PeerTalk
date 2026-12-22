package org.peertalk;

// Keep the original recipient through Android permission and lifecycle callbacks.
final class CallRequest {
    final String action,id,ticket;
    CallRequest(String action,String id,String ticket){
        this.action=clean(action);
        this.id=clean(id);
        this.ticket=clean(ticket);
    }
    static String clean(String raw){
        if(raw==null)return "";
        String s=raw.trim();
        return "null".equalsIgnoreCase(s)?"":s;
    }
    boolean incoming(){return "answer".equals(action);}
    boolean valid(){
        return !id.isEmpty() && (incoming() ? !ticket.isEmpty() : "call".equals(action)&&ticket.isEmpty());
    }
    boolean matches(String current){
        return !ticket.isEmpty()&&ticket.equals(current);
    }
}
