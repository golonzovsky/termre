#include <mupdf/fitz.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int main(int argc,char**argv){fz_context*ctx=fz_new_context(NULL,NULL,FZ_STORE_DEFAULT);fz_register_document_handlers(ctx);
 fz_try(ctx){fz_document*doc=fz_open_document(ctx,argv[1]);int pn=atoi(argv[2])-1;
  if(argc>3){fz_quad q[512];for(int i=3;i<argc;i++){int marks[512];int n=fz_search_page_number(ctx,doc,pn,argv[i],marks,q,512);int hits=0;for(int k=0;k<n;k++)if(marks[k])hits++;printf("%d\n",hits);}}
  else{fz_stext_options o={0};fz_stext_page*t=fz_new_stext_page_from_page_number(ctx,doc,pn,&o);fz_buffer*b=fz_new_buffer_from_stext_page(ctx,t);fwrite(fz_string_from_buffer(ctx,b),1,strlen(fz_string_from_buffer(ctx,b)),stdout);}
 }fz_catch(ctx){fprintf(stderr,"ERR %s\n",fz_caught_message(ctx));return 1;}return 0;}
