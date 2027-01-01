package org.peertalk;

import java.util.Set;
import java.util.HashSet;

// Called serially from ConnectivityManager callbacks. Initial snapshots
// describe the network the endpoint is already using.
final class NetworkState<N,A> {
    private N active;
    private Set<A> addresses;
    NetworkState(N initial){active=initial;}
    boolean available(N net){
        if(net.equals(active))return false;
        active=net;
        addresses=null;
        return true;
    }
    boolean properties(N net,Set<A> current){
        if(!net.equals(active))return false;
        boolean changed=addresses!=null&&!current.equals(addresses);
        addresses=new HashSet<>(current);
        return changed;
    }
    boolean lost(N net){
        if(!net.equals(active))return false;
        active=null;
        addresses=null;
        return true;
    }
}
