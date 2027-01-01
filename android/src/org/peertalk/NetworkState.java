package org.peertalk;

import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Objects;
import java.util.Set;

// Called serially from ConnectivityManager callbacks. Initial snapshots
// describe the network the endpoint is already using.
final class NetworkState<N> {
    // Keep only values that affect routing. DNS order indicates preference.
    // The snapshots stay in memory and never enter the diagnostic log.
    static final class Link {
        private final Set<?> addresses,defaults;
        private final List<?> dns;
        private final boolean privateDns;
        private final String privateName;
        Link(Set<?> addresses,Set<?> defaults,List<?> dns,boolean privateDns,String privateName){
            this.addresses=new HashSet<>(addresses);
            this.defaults=new HashSet<>(defaults);
            this.dns=new ArrayList<>(dns);
            this.privateDns=privateDns;
            this.privateName=privateName;
        }
        boolean matches(Link other){
            return addresses.equals(other.addresses)&&defaults.equals(other.defaults)
                &&dns.equals(other.dns)&&privateDns==other.privateDns
                &&Objects.equals(privateName,other.privateName);
        }
    }
    private N active;
    private Link link;
    private Boolean validated,resumed;
    private boolean blocked;
    NetworkState(N initial){active=initial;}
    private void select(N net){
        active=net;
        link=null;
        validated=resumed=null;
        blocked=false;
    }
    boolean available(N net){
        if(net.equals(active))return false;
        select(net);
        return true;
    }
    boolean properties(N net,Link current){
        if(!net.equals(active))return false;
        boolean changed=link!=null&&!current.matches(link);
        link=current;
        return changed&&!blocked;
    }
    // Retry on recovery. A failed Android internet probe alone says nothing
    // about whether an existing peer connection or a LAN route still works.
    boolean capabilities(N net,boolean valid,boolean running){
        if(!net.equals(active))return false;
        boolean recovered=(valid&&Boolean.FALSE.equals(validated))
            ||(running&&Boolean.FALSE.equals(resumed));
        validated=valid;
        resumed=running;
        return recovered&&!blocked;
    }
    boolean blocked(N net,boolean now){
        if(!net.equals(active))return false;
        boolean unblocked=blocked&&!now;
        blocked=now;
        return unblocked;
    }
    boolean lost(N net){
        if(!net.equals(active))return false;
        select(null);
        return true;
    }
}
